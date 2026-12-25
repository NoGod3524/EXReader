// SPDX-License-Identifier: MIT

//! Plain-text (UTF-8 and BOM-marked UTF-16LE/BE) decoder and bounded scanner
//! mirroring `src/formats.c`.

use exreader_core::anchor::Anchor;
use exreader_core::document::Document;
use exreader_core::error::{Control, Error, Format, Limits, Result, check_cancelled};
use exreader_core::fixed::{AnchorMatch, AnchorState};
use exreader_core::source::ByteSource;
use exreader_core::text::{KmpMatcher, decode_text, is_utf8_boundary};
use std::sync::Arc;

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

enum CursorSource<'a> {
    Borrowed(&'a dyn ByteSource),
    Shared(Arc<dyn ByteSource>),
}
impl CursorSource<'_> {
    fn as_source(&self) -> &dyn ByteSource {
        match self {
            Self::Borrowed(s) => *s,
            Self::Shared(s) => s.as_ref(),
        }
    }
}

/// Bounded streaming TXT paragraph cursor (`exr_txt_cursor`).
pub struct TxtCursor<'a> {
    source: CursorSource<'a>,
    peak: usize,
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
        Self::open(CursorSource::Borrowed(source), None)
    }

    /// Retain a seekable source for the lifetime of the cursor. The probe
    /// and subsequent short reads obey the same cancellation policy.
    pub fn from_shared(
        source: Arc<dyn ByteSource>,
        control: Option<&Control<'_>>,
    ) -> Result<TxtCursor<'static>> {
        TxtCursor::open(CursorSource::Shared(source), control)
    }

    /// Capacity of the retained input buffer.
    pub fn buffered_bytes(&self) -> usize {
        self.buf.capacity()
    }

    /// High-water mark of input and decoded line buffers, including trimming.
    pub fn peak_bytes(&self) -> usize {
        self.peak
    }

    fn open(source: CursorSource<'a>, control: Option<&Control<'_>>) -> Result<Self> {
        check_cancelled(control)?;
        let size = source.as_source().size();
        let probe_len = size.min(3) as usize;
        let mut prefix = [0u8; 3];
        if probe_len > 0 {
            exreader_core::source::read_exact_at(
                source.as_source(),
                0,
                &mut prefix[..probe_len],
                control,
            )?;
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
            peak: 0,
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
        if cp.source_offset > self.source.as_source().size() || cp.encoding != self.encoding {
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
            if self.pos >= self.source.as_source().size() {
                return Ok(None);
            }
            check_cancelled(control)?;
            let want = (self.source.as_source().size() - self.pos).min(4096) as usize;
            self.buf.resize(want, 0);
            exreader_core::source::read_exact_at(
                self.source.as_source(),
                self.pos,
                &mut self.buf,
                control,
            )?;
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
        check_cancelled(control)?;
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
                let text = trimmed.to_owned();
                self.peak = self
                    .peak
                    .max(self.buf.capacity() + line.capacity() + text.capacity());
                return Ok(Some((at, text)));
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
                    let text = trimmed.to_owned();
                    self.peak = self
                        .peak
                        .max(self.buf.capacity() + line.capacity() + text.capacity());
                    return Ok(Some((at, text)));
                }
                self.peak = self.peak.max(self.buf.capacity() + line.capacity());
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

/// Stream every non-empty, trimmed paragraph from a seekable TXT [`ByteSource`]
/// without retaining the document (`exr_txt_scan_source`).
///
/// Returns the total normalized projected UTF-8 byte extent (with one `\n`
/// separator between consecutive paragraphs). If `paragraph` returns an error,
/// scanning stops immediately and propagates that error.
pub fn scan_txt_source<F>(
    source: &dyn ByteSource,
    mut paragraph: F,
    control: Option<&Control<'_>>,
) -> Result<u64>
where
    F: FnMut(u64, &str) -> Result<()>,
{
    let mut cursor = TxtCursor::new(source)?;
    while let Some((offset, text)) = cursor.next_paragraph(control)? {
        paragraph(offset, &text)?;
    }
    Ok(cursor.extent())
}

/// Create a quote-and-context [`Anchor`] for normalized TXT byte offsets `[start, end)`
/// without buffering the entire source (`exr_txt_anchor_create_source`).
pub fn txt_anchor_create_source(
    source: &dyn ByteSource,
    start: usize,
    end: usize,
    control: Option<&Control<'_>>,
) -> Result<Anchor> {
    if start > end {
        return Err(Error::argument("Invalid TXT anchor range"));
    }
    if end - start > Limits::ANCHOR_QUOTE_LIMIT {
        return Err(Error::limit("Anchor quote exceeds 64 KiB"));
    }
    let first = start.saturating_sub(Limits::ANCHOR_CONTEXT_BYTES) as u64;
    let last = (end as u64).saturating_add(Limits::ANCHOR_CONTEXT_BYTES as u64);
    let mut window = Vec::with_capacity((end - start) + Limits::ANCHOR_CONTEXT_BYTES * 2 + 1);
    let copy_slice = |buf: &mut Vec<u8>, offset: u64, bytes: &[u8]| {
        let seg_end = offset.saturating_add(bytes.len() as u64);
        let lo = offset.max(first);
        let hi = seg_end.min(last);
        if lo < hi {
            let s = (lo - offset) as usize;
            let e = (hi - offset) as usize;
            buf.extend_from_slice(&bytes[s..e]);
        }
    };
    let extent = scan_txt_source(
        source,
        |offset, text| {
            if offset > 0 {
                copy_slice(&mut window, offset - 1, b"\n");
            }
            copy_slice(&mut window, offset, text.as_bytes());
            Ok(())
        },
        control,
    )?;
    if (end as u64) > extent {
        return Err(Error::argument("TXT anchor range beyond extent"));
    }
    let mut skip = 0usize;
    while skip < window.len() && (window[skip] & 0xc0) == 0x80 {
        skip += 1;
    }
    let base = (first as usize) + skip;
    let mut finish = window.len();
    if last < extent {
        // Trim any incomplete trailing UTF-8 sequence split by the right window edge.
        if let Err(err) = std::str::from_utf8(&window[skip..finish]) {
            finish = skip + err.valid_up_to();
        }
    }
    let slice = std::str::from_utf8(&window[skip..finish])
        .map_err(|_| Error::argument("TXT anchor range is not on UTF-8 boundaries"))?;
    if start < base || end < base || end - base > slice.len() {
        return Err(Error::argument(
            "TXT anchor range is not on UTF-8 boundaries",
        ));
    }
    let rel_start = start - base;
    let rel_end = end - base;
    if !is_utf8_boundary(slice.as_bytes(), rel_start)
        || !is_utf8_boundary(slice.as_bytes(), rel_end)
    {
        return Err(Error::argument(
            "TXT anchor range is not on UTF-8 boundaries",
        ));
    }
    let exact = slice[rel_start..rel_end].to_owned();
    let prefix = take_last_scalars(&slice[..rel_start], Limits::ANCHOR_CONTEXT_SCALARS);
    let suffix = take_first_scalars(&slice[rel_end..], Limits::ANCHOR_CONTEXT_SCALARS);
    let anchor = Anchor {
        start: Some(start),
        end: Some(end),
        exact: Some(exact),
        prefix: Some(prefix),
        suffix: Some(suffix),
        chapter: None,
    };
    anchor.validate()?;
    Ok(anchor)
}

/// Resolve a quote-and-context [`Anchor`] against streamed normalized TXT
/// using bounded KMP scratch without constructing a whole-document buffer
/// (`exr_txt_anchor_resolve_source`).
pub fn txt_anchor_resolve_source(
    source: &dyn ByteSource,
    anchor: &Anchor,
    control: Option<&Control<'_>>,
) -> Result<AnchorMatch> {
    anchor.validate()?;
    check_cancelled(control)?;
    let Some(_) = anchor.exact.as_deref() else {
        return Ok(AnchorMatch {
            state: AnchorState::Legacy,
            range: None,
        });
    };
    if anchor.chapter.as_deref().is_some_and(|c| !c.is_empty()) {
        return Ok(AnchorMatch {
            state: AnchorState::Missing,
            range: None,
        });
    }
    resolve_stream_anchor(
        anchor,
        |sink| {
            scan_txt_source(
                source,
                |offset, text| {
                    if offset > 0 {
                        sink("\n")?;
                    }
                    sink(text)
                },
                control,
            )
            .map(|_| ())
        },
        control,
    )
}

/// Resolve an anchor over normalized text chunks. The caller handles chapter
/// scope and supplies all text, including separators, in projection order.
pub fn resolve_stream_anchor(
    anchor: &Anchor,
    read: impl FnOnce(&mut dyn FnMut(&str) -> Result<()>) -> Result<()>,
    control: Option<&Control<'_>>,
) -> Result<AnchorMatch> {
    anchor.validate()?;
    check_cancelled(control)?;
    let Some(exact) = anchor.exact.as_deref() else {
        return Ok(AnchorMatch {
            state: AnchorState::Legacy,
            range: None,
        });
    };
    let prefix = anchor.prefix.as_deref().unwrap_or("");
    let suffix = anchor.suffix.as_deref().unwrap_or("");
    let mut state = StreamAnchorState::new(prefix, exact, suffix, control)?;
    if exact.is_empty() && prefix.is_empty() && !suffix.is_empty() {
        state.candidate(0, 1);
    }
    let mut extent = 0u64;
    read(&mut |text| {
        for &b in text.as_bytes() {
            state.feed_byte(b, extent);
            extent += 1;
        }
        Ok(())
    })?;
    if exact.is_empty() && prefix.is_empty() && suffix.is_empty() {
        if extent == 0 {
            state.candidate(0, 2);
        }
    } else if suffix.is_empty() {
        let start = if exact.is_empty() {
            Some(extent)
        } else if let Some(last) = state.right_last
            && last <= extent
            && exact.len() as u64 == extent - last
        {
            Some(last)
        } else {
            None
        };
        if let Some(s) = start {
            let score = if !prefix.is_empty() {
                if state.left_last == Some(s) { 2 } else { 1 }
            } else if s == 0 {
                2
            } else {
                1
            };
            state.candidate(s, score);
        }
    }
    if state.best_score == 0 {
        return Ok(AnchorMatch {
            state: AnchorState::Missing,
            range: None,
        });
    }
    if state.tied {
        return Ok(AnchorMatch {
            state: AnchorState::Ambiguous,
            range: None,
        });
    }
    let start = usize::try_from(state.best_start)
        .map_err(|_| Error::limit("Anchor offset exceeds addressable memory"))?;
    let end = start
        .checked_add(exact.len())
        .ok_or_else(|| Error::limit("Anchor offset overflow"))?;
    Ok(AnchorMatch {
        state: AnchorState::Found,
        range: Some((start, end)),
    })
}

struct StreamPattern {
    bytes: Vec<u8>,
    matcher: Option<KmpMatcher>,
    matched: usize,
}

impl StreamPattern {
    fn new(a: &str, b: &str, c: &str, control: Option<&Control<'_>>) -> Result<Self> {
        let mut bytes = Vec::with_capacity(a.len() + b.len() + c.len());
        bytes.extend_from_slice(a.as_bytes());
        bytes.extend_from_slice(b.as_bytes());
        bytes.extend_from_slice(c.as_bytes());
        let matcher = if bytes.is_empty() {
            None
        } else {
            Some(KmpMatcher::new(&bytes, control)?)
        };
        Ok(Self {
            bytes,
            matcher,
            matched: 0,
        })
    }

    fn feed(&mut self, byte: u8) -> bool {
        let Some(matcher) = &self.matcher else {
            return false;
        };
        while self.matched > 0 && byte != self.bytes[self.matched] {
            self.matched = matcher.prefix[self.matched - 1] as usize;
        }
        if byte == self.bytes[self.matched] {
            self.matched += 1;
        }
        if self.matched == self.bytes.len() {
            self.matched = matcher.prefix[self.matched - 1] as usize;
            return true;
        }
        false
    }
}

struct StreamAnchorState {
    left: StreamPattern,
    right: StreamPattern,
    full: StreamPattern,
    quote_len: u64,
    suffix_len: u64,
    prefix_empty: bool,
    suffix_empty: bool,
    best_start: u64,
    left_last: Option<u64>,
    right_last: Option<u64>,
    best_score: u32,
    tied: bool,
}

impl StreamAnchorState {
    fn new(prefix: &str, exact: &str, suffix: &str, control: Option<&Control<'_>>) -> Result<Self> {
        let left = StreamPattern::new(prefix, exact, "", control)?;
        let right = StreamPattern::new(exact, suffix, "", control)?;
        let full = if !prefix.is_empty() && !suffix.is_empty() {
            StreamPattern::new(prefix, exact, suffix, control)?
        } else {
            StreamPattern::new("", "", "", control)?
        };
        Ok(Self {
            left,
            right,
            full,
            quote_len: exact.len() as u64,
            suffix_len: suffix.len() as u64,
            prefix_empty: prefix.is_empty(),
            suffix_empty: suffix.is_empty(),
            best_start: 0,
            left_last: None,
            right_last: None,
            best_score: 0,
            tied: false,
        })
    }

    fn candidate(&mut self, start: u64, score: u32) {
        if score > self.best_score {
            self.best_score = score;
            self.best_start = start;
            self.tied = false;
        } else if score == self.best_score && start != self.best_start {
            self.tied = true;
        }
    }

    fn feed_byte(&mut self, byte: u8, at: u64) {
        let end = at + 1;
        if self.left.feed(byte) {
            let start = end - self.quote_len;
            self.left_last = Some(start);
            if !self.prefix_empty || start == 0 {
                self.candidate(start, 1);
            }
        }
        if self.right.feed(byte) {
            let start = end - self.quote_len - self.suffix_len;
            if self.suffix_empty {
                self.right_last = Some(start);
            } else {
                self.candidate(
                    start,
                    if self.prefix_empty && start == 0 {
                        2
                    } else {
                        1
                    },
                );
            }
        }
        if self.full.feed(byte) {
            let start = end - self.quote_len - self.suffix_len;
            self.candidate(start, 2);
        }
    }
}

fn take_last_scalars(s: &str, max_scalars: usize) -> String {
    let mut pos = s.len();
    for _ in 0..max_scalars {
        if let Some((idx, _)) = s[..pos].char_indices().next_back() {
            pos = idx;
        } else {
            break;
        }
    }
    s[pos..].to_owned()
}

fn take_first_scalars(s: &str, max_scalars: usize) -> String {
    let mut end = 0usize;
    for (i, (idx, ch)) in s.char_indices().enumerate() {
        if i >= max_scalars {
            break;
        }
        end = idx + ch.len_utf8();
    }
    s[..end].to_owned()
}
