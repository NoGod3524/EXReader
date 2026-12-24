// SPDX-License-Identifier: MIT

//! Plain-text (UTF-8 and BOM-marked UTF-16LE/BE) decoder and bounded scanner
//! mirroring `src/formats.c`.

use exreader_core::document::Document;
use exreader_core::error::{Control, Error, Format, Limits, Result, check_cancelled};
use exreader_core::source::ByteSource;
use exreader_core::text::{KmpMatcher, decode_text};

/// Maximum decoded paragraph budget for streaming TXT scans (64 KiB).
pub const MAX_TXT_PARAGRAPH_BYTES: usize = 65_536;

/// Decode plain text bytes (UTF-8 or BOM UTF-16LE/BE) into a structured [`Document`].
pub fn parse_txt(data: &[u8]) -> Result<Document> {
    if data.is_empty() {
        return Err(Error::argument("Invalid document bytes"));
    }
    if data.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("Input exceeds 128 MiB limit"));
    }
    let decoded = decode_text(data)?;
    let mut doc = Document::new_empty(Format::Txt);
    if !decoded.is_empty() {
        for line in decoded.split('\n') {
            doc.add_block(line, 0)?;
        }
    }
    doc.finish_projection()?;
    if doc.blocks().is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    Ok(doc)
}

/// Resumable TXT encoding marker stored in [`TxtCheckpoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxtEncoding {
    /// UTF-8 (with or without BOM).
    Utf8 = 0,
    /// BOM-marked UTF-16LE.
    Utf16Le = 1,
    /// BOM-marked UTF-16BE.
    Utf16Be = 2,
}

/// Resumable paragraph boundary checkpoint (`exr_txt_checkpoint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxtCheckpoint {
    /// Byte offset in the raw source.
    pub source_offset: u64,
    /// Byte offset in normalized projected text.
    pub projection_offset: u64,
    /// Detected source encoding.
    pub encoding: TxtEncoding,
    /// Whether the previous consumed scalar was `\r`.
    pub pending_cr: bool,
}

/// Bounded streaming TXT paragraph cursor (`exr_txt_cursor`).
pub struct TxtCursor<'a> {
    source: &'a dyn ByteSource,
    encoding: TxtEncoding,
    pos: u64,
    buf: Vec<u8>,
    buf_pos: usize,
    pending_cr: bool,
    extent: u64,
    finished: bool,
    failed: bool,
}

impl<'a> TxtCursor<'a> {
    /// Open a streaming TXT cursor over an immutable seekable [`ByteSource`].
    pub fn new(source: &'a dyn ByteSource) -> Result<Self> {
        let size = source.size();
        let probe_len = size.min(3) as usize;
        let mut prefix = [0u8; 3];
        if probe_len > 0 {
            exreader_core::source::read_exact_at(source, 0, &mut prefix[..probe_len], None)?;
        }
        let (encoding, start) = if probe_len >= 2 && prefix[0] == 0xff && prefix[1] == 0xfe {
            (TxtEncoding::Utf16Le, 2)
        } else if probe_len >= 2 && prefix[0] == 0xfe && prefix[1] == 0xff {
            (TxtEncoding::Utf16Be, 2)
        } else if probe_len >= 3 && prefix[0] == 0xef && prefix[1] == 0xbb && prefix[2] == 0xbf {
            (TxtEncoding::Utf8, 3)
        } else {
            (TxtEncoding::Utf8, 0)
        };
        Ok(Self {
            source,
            encoding,
            pos: start,
            buf: Vec::new(),
            buf_pos: 0,
            pending_cr: false,
            extent: 0,
            finished: false,
            failed: false,
        })
    }

    /// Return a checkpoint at the current paragraph boundary.
    pub fn checkpoint(&self) -> Result<TxtCheckpoint> {
        if self.failed {
            return Err(Error::argument("Invalid TXT checkpoint"));
        }
        let buffered_rem = (self.buf.len() - self.buf_pos) as u64;
        Ok(TxtCheckpoint {
            source_offset: self.pos.saturating_sub(buffered_rem),
            projection_offset: self.extent,
            encoding: self.encoding,
            pending_cr: self.pending_cr,
        })
    }

    /// Restore a previously captured checkpoint for the same source.
    pub fn restore(&mut self, cp: TxtCheckpoint) -> Result<()> {
        if cp.source_offset > self.source.size() || cp.encoding != self.encoding {
            return Err(Error::argument("Invalid TXT checkpoint"));
        }
        self.pos = cp.source_offset;
        self.buf.clear();
        self.buf_pos = 0;
        self.extent = cp.projection_offset;
        self.pending_cr = cp.pending_cr;
        self.finished = false;
        self.failed = false;
        Ok(())
    }

    fn next_byte(&mut self, control: Option<&Control<'_>>) -> Result<Option<u8>> {
        if self.buf_pos == self.buf.len() {
            if self.pos >= self.source.size() {
                return Ok(None);
            }
            check_cancelled(control)?;
            let want = (self.source.size() - self.pos).min(4096) as usize;
            self.buf.resize(want, 0);
            exreader_core::source::read_exact_at(self.source, self.pos, &mut self.buf, control)?;
            self.pos += want as u64;
            self.buf_pos = 0;
        }
        let b = self.buf[self.buf_pos];
        self.buf_pos += 1;
        Ok(Some(b))
    }

    fn next_scalar(&mut self, control: Option<&Control<'_>>) -> Result<Option<char>> {
        let Some(b0) = self.next_byte(control)? else {
            return Ok(None);
        };
        let ch = match self.encoding {
            TxtEncoding::Utf16Le | TxtEncoding::Utf16Be => {
                let is_le = self.encoding == TxtEncoding::Utf16Le;
                let b1 = self
                    .next_byte(control)?
                    .ok_or_else(|| Error::encoding("Truncated UTF-16"))?;
                let unit = if is_le {
                    u16::from_le_bytes([b0, b1])
                } else {
                    u16::from_be_bytes([b0, b1])
                };
                let code = if (0xd800..=0xdbff).contains(&unit) {
                    let b2 = self
                        .next_byte(control)?
                        .ok_or_else(|| Error::encoding("Unpaired UTF-16 surrogate"))?;
                    let b3 = self
                        .next_byte(control)?
                        .ok_or_else(|| Error::encoding("Unpaired UTF-16 surrogate"))?;
                    let lo = if is_le {
                        u16::from_le_bytes([b2, b3])
                    } else {
                        u16::from_be_bytes([b2, b3])
                    };
                    if !(0xdc00..=0xdfff).contains(&lo) {
                        return Err(Error::encoding("Unpaired UTF-16 surrogate"));
                    }
                    0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(lo) - 0xdc00)
                } else if (0xdc00..=0xdfff).contains(&unit) {
                    return Err(Error::encoding("Unpaired UTF-16 surrogate"));
                } else {
                    u32::from(unit)
                };
                char::from_u32(code).ok_or_else(|| Error::encoding("Invalid Unicode scalar"))?
            }
            TxtEncoding::Utf8 => {
                let len = if (0xc0..0xe0).contains(&b0) {
                    2
                } else if (0xe0..0xf0).contains(&b0) {
                    3
                } else if (0xf0..0xf8).contains(&b0) {
                    4
                } else {
                    1
                };
                let mut bytes = [0u8; 4];
                bytes[0] = b0;
                for slot in bytes.iter_mut().take(len).skip(1) {
                    *slot = self
                        .next_byte(control)?
                        .ok_or_else(|| Error::encoding("Truncated UTF-8"))?;
                }
                let s = std::str::from_utf8(&bytes[..len])
                    .map_err(|_| Error::encoding("Invalid UTF-8"))?;
                s.chars()
                    .next()
                    .ok_or_else(|| Error::encoding("Invalid UTF-8"))?
            }
        };
        if ch == '\0' {
            return Err(Error::encoding("NUL is not text"));
        }
        Ok(Some(ch))
    }

    /// Yield the next non-empty trimmed paragraph `(projected_offset, text)`.
    pub fn next_paragraph(
        &mut self,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(u64, String)>> {
        if self.failed {
            return Err(Error::argument("TXT cursor already failed"));
        }
        if self.finished {
            return Ok(None);
        }
        let mut line = String::new();
        loop {
            let opt = match self.next_scalar(control) {
                Ok(v) => v,
                Err(e) => {
                    self.failed = true;
                    return Err(e);
                }
            };
            let Some(ch) = opt else {
                self.finished = true;
                check_cancelled(control).inspect_err(|_| self.failed = true)?;
                let trimmed = line.trim_matches([' ', '\t']);
                if trimmed.is_empty() {
                    return Ok(None);
                }
                let at = if self.extent > 0 { self.extent + 1 } else { 0 };
                self.extent = at + trimmed.len() as u64;
                return Ok(Some((at, trimmed.to_owned())));
            };
            if ch == '\n' && self.pending_cr {
                self.pending_cr = false;
                continue;
            }
            self.pending_cr = ch == '\r';
            if ch == '\r' || ch == '\n' {
                let trimmed = line.trim_matches([' ', '\t']);
                if !trimmed.is_empty() {
                    let at = if self.extent > 0 { self.extent + 1 } else { 0 };
                    self.extent = at + trimmed.len() as u64;
                    return Ok(Some((at, trimmed.to_owned())));
                }
                line.clear();
            } else {
                if ch.len_utf8() > MAX_TXT_PARAGRAPH_BYTES.saturating_sub(line.len()) {
                    self.failed = true;
                    return Err(Error::limit("TXT paragraph exceeds scan budget"));
                }
                line.push(ch);
            }
        }
    }

    /// Total projected bytes emitted so far.
    pub fn extent(&self) -> u64 {
        self.extent
    }
}

/// Exact UTF-8 byte search across a streamed TXT [`ByteSource`] (`exr_txt_find_source`).
pub fn find_txt_source(
    source: &dyn ByteSource,
    query: &str,
    from: u64,
    control: Option<&Control<'_>>,
) -> Result<Option<(u64, u64)>> {
    let matcher = KmpMatcher::new(query.as_bytes(), control)?;
    let mut cursor = TxtCursor::new(source)?;
    let mut state = 0usize;
    let mut found: Option<(u64, u64)> = None;
    let qlen = query.len() as u64;

    while let Some((offset, text)) = cursor.next_paragraph(control)? {
        if found.is_none() {
            if offset > 0 && offset > from {
                let sep = *b"\n";
                if matcher.scan_from(&sep, 0, &mut state, control)?.is_some() {
                    let end = offset;
                    found = Some((end - qlen, end));
                }
            }
            if found.is_none() {
                let rel_from = from.saturating_sub(offset) as usize;
                if rel_from < text.len()
                    && let Some(end_rel) =
                        matcher.scan_from(text.as_bytes(), rel_from, &mut state, control)?
                {
                    let end = offset + end_rel as u64;
                    found = Some((end - qlen, end));
                }
            }
        }
    }
    if from > cursor.extent() {
        return Err(Error::argument("TXT search offset beyond extent"));
    }
    Ok(found)
}
