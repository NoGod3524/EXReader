// SPDX-License-Identifier: MIT

//! Bounded ISO-BMFF box and sample-table reader mirroring `src/bmff.c`.

use exreader_core::error::{Control, Error, Result, check_cancelled};
use exreader_core::source::ByteSource;

/// Construct a big-endian 4-byte ISO-BMFF box type code.
pub(crate) const fn box_type(a: u8, b: u8, c: u8, d: u8) -> u32 {
    ((a as u32) << 24) | ((b as u32) << 16) | ((c as u32) << 8) | (d as u32)
}

pub(crate) fn be16(p: &[u8]) -> u32 {
    (u32::from(p[0]) << 8) | u32::from(p[1])
}

pub(crate) fn be32(p: &[u8]) -> u32 {
    (be16(p) << 16) | be16(&p[2..])
}

pub(crate) fn be64(p: &[u8]) -> u64 {
    (u64::from(be32(p)) << 32) | u64::from(be32(&p[4..]))
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BmffBox {
    pub(crate) data: u64,
    pub(crate) end: u64,
    pub(crate) kind: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BmffTable {
    pub(crate) at: u64,
    pub(crate) count: u32,
    pub(crate) constant: u32,
    pub(crate) width: u32,
}

pub(crate) struct BmffReader<'a> {
    pub(crate) source: &'a dyn ByteSource,
    pub(crate) control: Option<&'a Control<'a>>,
    pub(crate) bytes: u64,
    pub(crate) limit: u64,
    pub(crate) boxes: u32,
}

impl<'a> BmffReader<'a> {
    pub(crate) fn new(
        source: &'a dyn ByteSource,
        control: Option<&'a Control<'a>>,
        limit: u64,
    ) -> Self {
        Self {
            source,
            control,
            bytes: 0,
            limit,
            boxes: 0,
        }
    }

    pub(crate) fn read(&mut self, at: u64, out: &mut [u8]) -> Result<()> {
        let size = out.len() as u64;
        if at > self.source.size() || size > self.source.size() - at {
            return Err(Error::format("ISO-BMFF field exceeds source"));
        }
        if size > self.limit.saturating_sub(self.bytes) {
            return Err(Error::limit("ISO-BMFF operation exceeds read budget"));
        }
        self.bytes += size;
        let mut done = 0usize;
        while done < out.len() {
            check_cancelled(self.control)?;
            let got = self.source.read_at(at + done as u64, &mut out[done..])?;
            if got == 0 || got > out.len() - done {
                return Err(Error::io("Invalid or short ISO-BMFF source read"));
            }
            done += got;
        }
        // A short-read callback can request cancellation on the last chunk.
        check_cancelled(self.control)
    }

    pub(crate) fn box_at(&mut self, at: u64, end: u64) -> Result<BmffBox> {
        self.boxes += 1;
        if self.boxes > 65_536 {
            return Err(Error::limit("ISO-BMFF box count exceeds 65536"));
        }
        if at > end || end - at < 8 {
            return Err(Error::format("Truncated ISO-BMFF box header"));
        }
        let mut bytes = [0u8; 16];
        self.read(at, &mut bytes[..8])?;
        let mut size = u64::from(be32(&bytes[..4]));
        let kind = be32(&bytes[4..8]);
        let mut header = 8u64;
        if size == 1 {
            if end - at < 16 {
                return Err(Error::format("Truncated ISO-BMFF extended box"));
            }
            self.read(at + 8, &mut bytes[8..16])?;
            size = be64(&bytes[8..16]);
            header = 16;
        } else if size == 0 {
            size = end - at;
        }
        if kind == box_type(b'u', b'u', b'i', b'd') {
            header += 16;
        }
        if size < header || size > end - at {
            return Err(Error::format("Invalid ISO-BMFF box size"));
        }
        Ok(BmffBox {
            data: at + header,
            end: at + size,
            kind,
        })
    }

    pub(crate) fn child_opt(&mut self, parent: BmffBox, kind: u32) -> Result<Option<BmffBox>> {
        let mut at = parent.data;
        let mut found: Option<BmffBox> = None;
        while at < parent.end {
            let child = self.box_at(at, parent.end)?;
            if child.kind == kind {
                if found.is_some() {
                    return Err(Error::format("Duplicate ISO-BMFF structural box"));
                }
                found = Some(child);
            }
            at = child.end;
        }
        Ok(found)
    }

    pub(crate) fn child_req(&mut self, parent: BmffBox, kind: u32) -> Result<BmffBox> {
        self.child_opt(parent, kind)?
            .ok_or_else(|| Error::format("Missing ISO-BMFF structural box"))
    }

    pub(crate) fn header(&mut self, b: BmffBox, out: &mut [u8]) -> Result<()> {
        if (out.len() as u64) > b.end - b.data {
            return Err(Error::format("Truncated ISO-BMFF box fields"));
        }
        self.read(b.data, out)
    }

    pub(crate) fn time(&mut self, b: BmffBox) -> Result<(u8, u32, u64)> {
        let mut buf = [0u8; 32];
        self.header(b, &mut buf[..4])?;
        if buf[1] != 0 || buf[2] != 0 || buf[3] != 0 || buf[0] > 1 {
            return Err(Error::format(
                "Unsupported ISO-BMFF time header version/flags",
            ));
        }
        let ver = buf[0];
        let len = if ver != 0 { 32 } else { 20 };
        self.header(b, &mut buf[..len])?;
        let (scale, duration) = if ver != 0 {
            (be32(&buf[20..24]), be64(&buf[24..32]))
        } else {
            (be32(&buf[12..16]), u64::from(be32(&buf[16..20])))
        };
        if scale == 0 {
            return Err(Error::format("Zero ISO-BMFF timescale"));
        }
        Ok((ver, scale, duration))
    }

    pub(crate) fn table_box(&mut self, b: BmffBox, width: u32, bounded: bool) -> Result<BmffTable> {
        let mut buf = [0u8; 8];
        self.header(b, &mut buf)?;
        if be32(&buf[..4]) != 0 {
            return Err(Error::format("Unsupported ISO-BMFF table version/flags"));
        }
        let count = be32(&buf[4..8]);
        let at = b.data + 8;
        if count == 0 {
            return Err(Error::format("Empty ISO-BMFF sample table"));
        }
        if bounded && count > 65_536 {
            return Err(Error::limit("ISO-BMFF table exceeds 65536 runs"));
        }
        let bytes = u64::from(count) * u64::from(width);
        if bytes > b.end - at {
            return Err(Error::format("Truncated ISO-BMFF table entries"));
        }
        Ok(BmffTable {
            at,
            count,
            constant: 0,
            width,
        })
    }

    pub(crate) fn size_box(&mut self, b: BmffBox) -> Result<BmffTable> {
        let mut buf = [0u8; 12];
        self.header(b, &mut buf)?;
        if be32(&buf[..4]) != 0 {
            return Err(Error::format(
                "Unsupported ISO-BMFF sample-size version/flags",
            ));
        }
        let count = be32(&buf[8..12]);
        let at = b.data + 12;
        let (constant, width) = if b.kind == box_type(b's', b't', b's', b'z') {
            (be32(&buf[4..8]), 32u32)
        } else {
            if buf[4] != 0 || buf[5] != 0 || buf[6] != 0 || !matches!(buf[7], 4 | 8 | 16) {
                return Err(Error::format("Invalid compact ISO-BMFF sample sizes"));
            }
            (0u32, u32::from(buf[7]))
        };
        if count == 0 || constant > 65_536 {
            return Err(Error::format("Empty/oversized ISO-BMFF media samples"));
        }
        let need = if constant != 0 {
            0
        } else {
            (u64::from(count) * u64::from(width)).div_ceil(8)
        };
        if need > b.end - at {
            return Err(Error::format("Truncated ISO-BMFF sample-size table"));
        }
        Ok(BmffTable {
            at,
            count,
            constant,
            width,
        })
    }

    pub(crate) fn sample_size(&mut self, table: BmffTable, sample: u32) -> Result<u32> {
        if sample >= table.count {
            return Err(Error::format("ISO-BMFF sample index exceeds table"));
        }
        let size = if table.constant != 0 {
            table.constant
        } else {
            let width = table.width;
            let bytes = if width == 4 { 1 } else { (width / 8) as usize };
            let mut b = [0u8; 4];
            self.read(
                table.at + u64::from(sample) * u64::from(width) / 8,
                &mut b[..bytes],
            )?;
            match width {
                4 => {
                    if (sample & 1) != 0 {
                        u32::from(b[0] & 15)
                    } else {
                        u32::from(b[0] >> 4)
                    }
                }
                8 => u32::from(b[0]),
                16 => be16(&b[..2]),
                _ => be32(&b[..4]),
            }
        };
        if size == 0 || size > 65_536 {
            return Err(Error::format(
                "ISO-BMFF media sample exceeds 64 KiB or is empty",
            ));
        }
        Ok(size)
    }

    pub(crate) fn sc_entry(&mut self, table: BmffTable, index: u32) -> Result<[u32; 3]> {
        if index >= table.count {
            return Err(Error::format(
                "ISO-BMFF sample-to-chunk index exceeds table",
            ));
        }
        let mut b = [0u8; 12];
        self.read(table.at + u64::from(index) * 12, &mut b)?;
        Ok([be32(&b[0..4]), be32(&b[4..8]), be32(&b[8..12])])
    }

    pub(crate) fn validate_sc(
        &mut self,
        sizes: BmffTable,
        chunks: BmffTable,
        sc: BmffTable,
    ) -> Result<()> {
        let mut current = self.sc_entry(sc, 0)?;
        if current[0] != 1 {
            return Err(Error::format(
                "ISO-BMFF first sample-to-chunk entry must start at chunk 1",
            ));
        }
        let mut samples = 0u64;
        for i in 0..sc.count {
            let mut next = [0u32; 3];
            let end = if i + 1 < sc.count {
                next = self.sc_entry(sc, i + 1)?;
                u64::from(next[0])
            } else {
                u64::from(chunks.count) + 1
            };
            if current[0] == 0
                || current[0] > chunks.count
                || end <= u64::from(current[0])
                || end > u64::from(chunks.count) + 1
                || current[1] == 0
                || current[2] != 1
            {
                return Err(Error::format("Invalid ISO-BMFF sample-to-chunk run"));
            }
            let count = (end - u64::from(current[0])) * u64::from(current[1]);
            if count > u64::from(sizes.count) - samples {
                return Err(Error::format(
                    "ISO-BMFF chunk sample counts exceed size table",
                ));
            }
            samples += count;
            if i + 1 < sc.count {
                current = next;
            }
        }
        if samples != u64::from(sizes.count) {
            return Err(Error::format(
                "ISO-BMFF sample-to-chunk coverage is incomplete",
            ));
        }
        Ok(())
    }

    pub(crate) fn chunk_offset(&mut self, table: BmffTable, chunk: u32) -> Result<u64> {
        if chunk >= table.count {
            return Err(Error::format("ISO-BMFF chunk index exceeds offset table"));
        }
        let mut b = [0u8; 8];
        let len = table.width as usize;
        self.read(
            table.at + u64::from(chunk) * u64::from(table.width),
            &mut b[..len],
        )?;
        Ok(if table.width == 8 {
            be64(&b[..8])
        } else {
            u64::from(be32(&b[..4]))
        })
    }
}
