// SPDX-License-Identifier: MIT

//! A 7z StreamsInfo may omit SubStreamsInfo when each folder has one stream.
//! sevenz-rust2 0.30 requires the section for nonempty files. On that specific
//! error, make the default explicit in a private copy of the raw header. Only
//! the metadata reader sees this copy. Extraction still uses the real source.

use std::io::Cursor;

use super::{
    Archive, ByteSource, Control, Error, MAX_SEVENZ_CODERS, MAX_SEVENZ_ENTRIES, Password, Result,
    map_error, read_exact_at, read_varint,
};

fn malformed() -> Error {
    Error::format("Invalid 7Z streams header")
}

struct Header<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Header<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(count).ok_or_else(malformed)?;
        let bytes = self.data.get(self.at..end).ok_or_else(malformed)?;
        self.at = end;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn number(&mut self) -> Result<u64> {
        read_varint(self.data, &mut self.at).ok_or_else(malformed)
    }

    fn skip_property(&mut self) -> Result<()> {
        let length = usize::try_from(self.number()?).map_err(|_| malformed())?;
        self.take(length)?;
        Ok(())
    }

    // PackInfo and UnpackInfo can each carry a set of optional CRCs.
    fn end_section(&mut self, count: usize) -> Result<()> {
        if self.data.get(self.at) == Some(&10) {
            self.at += 1;
            let present = if self.byte()? == 0 {
                let bits = self.take(count.div_ceil(8))?;
                (0..count)
                    .filter(|&i| bits[i / 8] & (0x80 >> (i % 8)) != 0)
                    .count()
            } else {
                count
            };
            self.take(present * 4)?;
        }
        if self.byte()? != 0 {
            return Err(malformed());
        }
        Ok(())
    }

    // As in the native SDK, supported filter chains have one input and
    // output per coder. The library validates the full graph on re-read.
    fn folder(&mut self) -> Result<usize> {
        let count = self.number()?;
        if !(1..=MAX_SEVENZ_CODERS as u64).contains(&count) {
            return Err(Error::unsupported("Unsupported 7Z coder count"));
        }
        for _ in 0..count {
            let flags = self.byte()?;
            let len = flags & 0x0f;
            if !(1..=8).contains(&len) || flags & 0xc0 != 0 {
                return Err(malformed());
            }
            self.take(usize::from(len))?;
            if flags & 0x10 != 0 && (self.number()? != 1 || self.number()? != 1) {
                return Err(Error::unsupported("Unsupported multi-input 7Z coder"));
            }
            if flags & 0x20 != 0 {
                self.skip_property()?;
            }
        }
        for _ in 1..count {
            self.number()?;
            self.number()?;
        }
        Ok(count as usize)
    }

    // Walk lengths and markers. The same bytes can appear in CRCs, coder
    // properties or UTF-16 file names, so a byte-pattern search is unsafe.
    fn insertion_point(mut self, body_size: u64) -> Result<usize> {
        if self.byte()? != 1 {
            return Err(malformed());
        }
        if self.data.get(self.at) == Some(&2) {
            self.at += 1;
            while self.byte()? != 0 {
                self.skip_property()?;
            }
        }
        if self.take(2)? != [4, 6] {
            return Err(malformed());
        }
        let mut room = body_size
            .checked_sub(self.number()?)
            .ok_or_else(malformed)?;
        let count = self.number()?;
        if count > MAX_SEVENZ_ENTRIES as u64 {
            return Err(Error::limit("7Z exceeds 10000 blocks"));
        }
        if count == 0 || self.byte()? != 9 {
            return Err(malformed());
        }
        for _ in 0..count {
            room = room.checked_sub(self.number()?).ok_or_else(malformed)?;
        }
        self.end_section(count as usize)?;
        if self.take(2)? != [7, 11] || self.number()? != count || self.byte()? != 0 {
            return Err(malformed());
        }
        let mut outputs = 0;
        for _ in 0..count {
            outputs += self.folder()?;
        }
        if self.byte()? != 12 {
            return Err(malformed());
        }
        for _ in 0..outputs {
            self.number()?;
        }
        self.end_section(count as usize)?;
        let at = self.at;
        if self.take(2)? != [0, 5] {
            return Err(malformed());
        }
        if self.number()? > MAX_SEVENZ_ENTRIES as u64 {
            return Err(Error::limit("7Z exceeds 10000 entries"));
        }
        Ok(at)
    }
}

pub(super) fn read(
    source: &dyn ByteSource,
    control: Option<&Control<'_>>,
    signature: &[u8; 32],
    offset: u64,
    size: usize,
    memory_kb: usize,
) -> Result<Archive> {
    let len = size.checked_add(34).ok_or_else(malformed)?;
    let mut buf = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| Error::limit("7Z header exceeds available memory"))?;
    buf.resize(len, 0);
    let end = len - 2;
    read_exact_at(source, 32 + offset, &mut buf[32..end], control)?;
    if crc32fast::hash(&buf[32..end]).to_le_bytes() != signature[28..32] {
        return Err(Error::format("Invalid 7Z next-header CRC"));
    }
    let at = 32
        + Header {
            data: &buf[32..end],
            at: 0,
        }
        .insertion_point(offset)?;
    buf.copy_within(at..end, at + 2);
    buf[at..at + 2].copy_from_slice(&[8, 0]);
    // Put the header directly after the signature for this metadata-only
    // cursor. PackInfo offsets are unchanged and refer to the original body.
    buf[..8].copy_from_slice(&signature[..8]);
    buf[20..28].copy_from_slice(&((len - 32) as u64).to_le_bytes());
    let header_crc = crc32fast::hash(&buf[32..]);
    buf[28..32].copy_from_slice(&header_crc.to_le_bytes());
    let start_crc = crc32fast::hash(&buf[12..32]);
    buf[8..12].copy_from_slice(&start_crc.to_le_bytes());
    Archive::read_with_memory_limit(&mut Cursor::new(buf), &Password::empty(), memory_kb)
        .map_err(map_error)
}
