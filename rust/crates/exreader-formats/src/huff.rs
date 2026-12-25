// SPDX-License-Identifier: MIT

//! Bounded PalmDOC LZ77 and HUFF/CDIC decoders mirroring `src/formats.c` and `src/huff.c`.

use exreader_core::error::{Error, Limits, Result};

/// Decode one PalmDOC LZ77-compressed record without cross-record references.
pub fn decode_palmdoc(record: &[u8], out: &mut Vec<u8>) -> Result<()> {
    decode_palmdoc_limited(record, out, Limits::MAX_TEXT)
}

pub(crate) fn decode_palmdoc_limited(
    record: &[u8],
    out: &mut Vec<u8>,
    max_output: usize,
) -> Result<()> {
    let base = out.len();
    let mut i = 0usize;
    while i < record.len() {
        let b = record[i];
        i += 1;
        if (1..=8).contains(&b) {
            let n = usize::from(b);
            if n > record.len() - i {
                return Err(Error::format("Truncated PalmDOC literal"));
            }
            if n > max_output.saturating_sub(out.len()) {
                return Err(Error::limit("PalmDOC text exceeds size limit"));
            }
            out.extend_from_slice(&record[i..i + n]);
            i += n;
        } else if b <= 127 {
            if out.len() >= max_output {
                return Err(Error::limit("PalmDOC text exceeds size limit"));
            }
            out.push(b);
        } else if b >= 192 {
            if 2 > max_output.saturating_sub(out.len()) {
                return Err(Error::limit("PalmDOC text exceeds size limit"));
            }
            out.push(b' ');
            out.push(b ^ 128);
        } else {
            if i == record.len() {
                return Err(Error::format("Truncated PalmDOC back reference"));
            }
            let pair = (u16::from(b) << 8) | u16::from(record[i]);
            i += 1;
            let distance = ((pair & 16_383) >> 3) as usize;
            let length = ((pair & 7) + 3) as usize;
            if distance == 0 || distance > out.len() - base {
                return Err(Error::format("PalmDOC reference leaves its record"));
            }
            if length > max_output.saturating_sub(out.len()) {
                return Err(Error::limit("PalmDOC text exceeds size limit"));
            }
            for _ in 0..length {
                let ch = out[out.len() - distance];
                out.push(ch);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum PhraseState {
    Unexpanded,
    Expanding,
    Expanded,
}

struct Phrase<'a> {
    encoded: &'a [u8],
    decoded: Vec<u8>,
    literal: bool,
    state: PhraseState,
}

/// Bounded Mobipocket HUFF/CDIC dictionary decoder.
pub struct HuffDecoder<'a> {
    lengths: [u32; 256],
    terminal: [bool; 256],
    fast_max: [u64; 256],
    minimum: [u64; 33],
    maximum: [u64; 33],
    phrases: Vec<Phrase<'a>>,
    memory: usize,
    work: usize,
    symbols: usize,
    output_limit: usize,
}

impl<'a> HuffDecoder<'a> {
    /// Parse `HUFF` record 0 and following `CDIC` dictionary records.
    pub fn open(records: &[&'a [u8]]) -> Result<Self> {
        if records.len() < 2 {
            return Err(Error::format("HUFF requires CDIC dictionaries"));
        }
        let huff = records[0];
        if huff.len() < 24 || &huff[0..4] != b"HUFF" || be32(huff, 4) != 24 {
            return Err(Error::format("Invalid HUFF/CDIC tables"));
        }
        let off1 = be32(huff, 8) as usize;
        let off2 = be32(huff, 12) as usize;
        if off1 < 24
            || off2 < 24
            || off1 > huff.len()
            || huff.len() - off1 < 1024
            || off2 > huff.len()
            || huff.len() - off2 < 256
        {
            return Err(Error::format("Invalid HUFF/CDIC tables"));
        }
        let mut lengths = [0u32; 256];
        let mut terminal = [false; 256];
        let mut fast_max = [0u64; 256];
        for i in 0..256 {
            let entry = be32(huff, off1 + i * 4);
            let len = entry & 31;
            if len == 0 || (len <= 8 && (entry & 128) == 0) {
                return Err(Error::format("Invalid HUFF/CDIC tables"));
            }
            lengths[i] = len;
            terminal[i] = (entry & 128) != 0;
            fast_max[i] = ((u64::from(entry >> 8) + 1) << (32 - len)) - 1;
        }
        let mut minimum = [0u64; 33];
        let mut maximum = [0u64; 33];
        for i in 1..=32 {
            minimum[i] = u64::from(be32(huff, off2 + (i - 1) * 8)) << (32 - i);
            maximum[i] = ((u64::from(be32(huff, off2 + (i - 1) * 8 + 4)) + 1) << (32 - i)) - 1;
        }
        let mut total = 0usize;
        let mut loaded = 0usize;
        for (idx, &cdic) in records.iter().enumerate().skip(1) {
            if cdic.len() < 16 || &cdic[0..4] != b"CDIC" || be32(cdic, 4) != 16 {
                return Err(Error::format("Invalid HUFF/CDIC tables"));
            }
            let declared = be32(cdic, 8) as usize;
            let bits = be32(cdic, 12);
            if declared == 0 || bits > 16 {
                return Err(Error::format("Invalid HUFF/CDIC tables"));
            }
            if declared > 1024 * 1024 {
                return Err(Error::limit("HUFF dictionary allocation limit exceeded"));
            }
            if idx == 1 {
                total = declared;
            } else if declared != total {
                return Err(Error::format("Invalid HUFF/CDIC tables"));
            }
            if loaded >= total {
                return Err(Error::format("Invalid HUFF/CDIC tables"));
            }
            let n = (1usize << bits).min(total - loaded);
            if n > (cdic.len() - 16) / 2 {
                return Err(Error::format("Invalid HUFF/CDIC tables"));
            }
            loaded += n;
        }
        if loaded != total {
            return Err(Error::format("Invalid HUFF/CDIC tables"));
        }

        let mut phrases = Vec::with_capacity(total);
        loaded = 0;
        for &cdic in &records[1..] {
            let bits = be32(cdic, 12);
            let n = (1usize << bits).min(total - loaded);
            for j in 0..n {
                let offset = usize::from(be16(cdic, 16 + j * 2));
                if offset < n * 2 || offset > cdic.len() - 16 || cdic.len() - 16 - offset < 2 {
                    return Err(Error::format("Invalid HUFF/CDIC tables"));
                }
                let encoded_hdr = be16(cdic, 16 + offset);
                let size = usize::from(encoded_hdr & 32_767);
                if size > cdic.len() - 18 - offset {
                    return Err(Error::format("Invalid HUFF/CDIC tables"));
                }
                let slice = &cdic[18 + offset..18 + offset + size];
                let literal = (encoded_hdr & 32_768) != 0;
                phrases.push(Phrase {
                    encoded: slice,
                    decoded: Vec::new(),
                    literal,
                    state: if literal {
                        PhraseState::Expanded
                    } else {
                        PhraseState::Unexpanded
                    },
                });
            }
            loaded += n;
        }
        Ok(Self {
            lengths,
            terminal,
            fast_max,
            minimum,
            maximum,
            phrases,
            memory: 0,
            work: 0,
            symbols: 0,
            output_limit: Limits::MAX_TEXT,
        })
    }

    /// Decode one independent compressed record into `out`.
    pub fn decode_record(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<()> {
        self.decode_record_limited(data, out, Limits::MAX_TEXT)
    }

    pub(crate) fn decode_record_limited(
        &mut self,
        data: &[u8],
        out: &mut Vec<u8>,
        max_output: usize,
    ) -> Result<()> {
        self.output_limit = max_output.min(Limits::MAX_TEXT);
        self.work = 0;
        self.symbols = 0;
        self.decode_inner(data, out, 0)
    }

    fn expand_phrase(&mut self, index: usize, depth: usize) -> Result<()> {
        match self.phrases[index].state {
            PhraseState::Expanded => return Ok(()),
            PhraseState::Expanding => return Err(Error::format("Cyclic CDIC phrase")),
            PhraseState::Unexpanded => {}
        }
        if depth >= 64 {
            return Err(Error::limit("CDIC phrase nesting exceeds 64"));
        }
        self.phrases[index].state = PhraseState::Expanding;
        let encoded = self.phrases[index].encoded;
        let mut buf = Vec::new();
        let before_mem = self.memory;
        let res = self.decode_inner(encoded, &mut buf, depth + 1);
        match res {
            Ok(()) => {
                self.phrases[index].decoded = buf;
                self.phrases[index].state = PhraseState::Expanded;
                Ok(())
            }
            Err(e) => {
                self.memory = before_mem;
                self.phrases[index].state = PhraseState::Unexpanded;
                Err(e)
            }
        }
    }

    fn decode_inner(&mut self, data: &[u8], out: &mut Vec<u8>, depth: usize) -> Result<()> {
        let mut pos = 0usize;
        let mut window = 0u64;
        let mut available = 0u32;
        let mut tracked_cap = 0usize;
        let max_work = (Limits::MAX_INPUT as usize) * 2;
        while pos < data.len() || available > 0 {
            while available < 32 && pos < data.len() {
                window = (window << 8) | u64::from(data[pos]);
                pos += 1;
                available += 8;
            }
            let code = if available >= 32 {
                (window >> (available - 32)) as u32
            } else {
                (window << (32 - available)) as u32
            };
            let slot = (code >> 24) as usize;
            let mut len = self.lengths[slot];
            let mut maximum = self.fast_max[slot];
            if len > available && pos == data.len() {
                break;
            }
            if !self.terminal[slot] {
                while len <= 32 && u64::from(code) < self.minimum[len as usize] {
                    len += 1;
                    if len > 32 {
                        return Err(Error::format("Invalid HUFF code prefix"));
                    }
                    if len > available && pos == data.len() {
                        return Ok(());
                    }
                }
                if len > 32 {
                    return Err(Error::format("Invalid HUFF code prefix"));
                }
                maximum = self.maximum[len as usize];
            }
            if len > available {
                break;
            }
            if maximum < u64::from(code) {
                return Err(Error::format("Invalid HUFF code interval"));
            }
            let index = ((maximum - u64::from(code)) >> (32 - len)) as usize;
            if index >= self.phrases.len() {
                return Err(Error::format("HUFF code exceeds phrase dictionary"));
            }
            self.symbols += 1;
            if self.symbols > Limits::MAX_INPUT as usize {
                return Err(Error::limit("HUFF symbol work exceeds limit"));
            }
            available -= len;
            window &= if available > 0 {
                (1u64 << available) - 1
            } else {
                0
            };
            self.expand_phrase(index, depth)?;
            let slice = if self.phrases[index].literal {
                self.phrases[index].encoded
            } else {
                self.phrases[index].decoded.as_slice()
            };
            if slice.len() > self.output_limit.saturating_sub(out.len())
                || slice.len() > max_work.saturating_sub(self.work)
            {
                return Err(Error::limit("HUFF output or expansion work exceeds limit"));
            }
            if !slice.is_empty() {
                // Match src/huff.c's working-memory accounting (power-of-two capacity
                // with +1 guard byte, capped at MAX_TEXT + 1, summed across active phrases).
                let need = out.len() + slice.len() + 1;
                if need > tracked_cap {
                    let mut next = if tracked_cap == 0 { 64 } else { tracked_cap };
                    while next < need {
                        next = if next > Limits::MAX_TEXT.div_ceil(2) {
                            Limits::MAX_TEXT + 1
                        } else {
                            next * 2
                        };
                    }
                    let delta = next - tracked_cap;
                    if delta > (Limits::MAX_INPUT as usize).saturating_sub(self.memory) {
                        return Err(Error::limit("HUFF decoded working memory exceeds 128 MiB"));
                    }
                    self.memory += delta;
                    tracked_cap = next;
                }
                out.extend_from_slice(slice);
                self.work += slice.len();
            }
        }
        if depth == 0 {
            self.memory = self.memory.saturating_sub(tracked_cap);
        }
        Ok(())
    }
}

/// Big-endian `u16` helper shared with MOBI/KF8 parsers.
pub fn be16(b: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([b[off], b[off + 1]])
}

/// Big-endian `u32` helper shared with MOBI/KF8 parsers.
pub fn be32(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
