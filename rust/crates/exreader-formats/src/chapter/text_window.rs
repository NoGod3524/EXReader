// SPDX-License-Identifier: MIT

//! Sequential, seek-by-replay access to indexed XML text. A window stores
//! original XML bytes. Whitespace is normalized only for requested text nodes.

use super::{ChapterIndex, ChapterSource, decode_reference, map_xml_error};
use exreader_core::document::{NodeKind, is_projection_cjk, is_projection_space};
use exreader_core::error::{Control, Error, Result, check_cancelled};
use quick_xml::{Reader, events::Event};

/// Measured capacities of the current raw XML cache and transient decodes.
#[derive(Clone, Copy, Default, Debug)]
pub struct TextWindowStats {
    /// Live bytes in the source window.
    pub retained: usize,
    /// Largest window plus transient text allocation.
    pub peak: usize,
    /// Number of distinct windows read from the source.
    pub loaded: usize,
    /// Number of replaced source windows.
    pub evicted: usize,
}

struct Window {
    bytes: Vec<u8>,
    origin: usize,
    target: usize,
    budget: usize,
    stats: TextWindowStats,
}

impl Window {
    fn new(target: usize, budget: usize) -> Result<Self> {
        if target == 0 {
            return Err(Error::argument("Zero-size chapter window"));
        }
        if budget < 8192 {
            return Err(Error::limit("Not enough space for chapter input"));
        }
        Ok(Self {
            bytes: Vec::new(),
            origin: 0,
            target,
            budget,
            stats: TextWindowStats::default(),
        })
    }

    fn reset(&mut self) {
        self.origin = 0;
        if !self.bytes.is_empty() {
            self.stats.evicted += 1;
        }
        self.bytes = Vec::new();
        self.stats.retained = 0;
    }

    fn fill(
        &mut self,
        source: &mut dyn ChapterSource,
        extent: usize,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        let mut at = self.origin + self.bytes.len();
        if start < self.origin || end > extent || end < start {
            return Err(Error::argument("Invalid chapter text span"));
        }
        if end <= at {
            return Ok(());
        }
        let size = end - start;
        // The original span, decoded XML text and its normalized projection
        // can be live together. A single oversized inline unit may grow the
        // window beyond the preferred size, never beyond the workspace.
        let max_window = self
            .budget
            .checked_sub(2 * size + 1)
            .ok_or_else(|| Error::limit("Chapter text node exceeds workspace"))?;
        if size > max_window {
            return Err(Error::limit("Chapter text node exceeds workspace"));
        }
        let len = self.target.min(max_window).max(size).min(extent - start);
        if !self.bytes.is_empty() {
            self.stats.evicted += 1;
        }
        let overlap = at.saturating_sub(start);
        if overlap != 0 {
            self.bytes.copy_within(start - self.origin.., 0);
        }
        self.bytes.truncate(overlap);
        if at < start {
            let mut skip = [0u8; 8192];
            while at < start {
                let want = (start - at).min(skip.len());
                let got = read_some(source, &mut skip[..want], control)?;
                at += got;
            }
        }
        if self.bytes.capacity() < len || self.bytes.capacity() > max_window {
            if overlap == 0 {
                self.bytes = Vec::new();
            }
            let transient = self.bytes.capacity() + len;
            if transient > self.budget {
                return Err(Error::limit("Chapter window growth exceeds budget"));
            }
            self.stats.peak = self.stats.peak.max(transient);
            let mut next = Vec::with_capacity(len);
            next.extend_from_slice(&self.bytes);
            self.bytes = next;
        }
        self.origin = start;
        self.bytes.resize(len, 0);
        let mut used = overlap;
        while used < len {
            let next = (used + 32768).min(len);
            used += read_some(source, &mut self.bytes[used..next], control)?;
        }
        self.stats.loaded += 1;
        self.stats.retained = self.bytes.capacity();
        self.stats.peak = self.stats.peak.max(self.bytes.capacity());
        Ok(())
    }

    fn text(&mut self, index: &ChapterIndex, node: usize, projected: bool) -> Result<String> {
        let (start, end) = index
            .source_range(node)
            .ok_or_else(|| Error::argument("Unknown chapter node"))?;
        let bytes = &self.bytes[start - self.origin..end - self.origin];
        if self.bytes.capacity() + bytes.len() * 2 + 1 > self.budget {
            return Err(Error::limit("Chapter text decode exceeds workspace"));
        }
        let decoded = decode(bytes)?;
        let mut peak = self.bytes.capacity() + decoded.capacity();
        let result = if projected {
            let (a, b) = index
                .projected_range(node)
                .ok_or_else(|| Error::argument("Hidden text has no projection"))?;
            let expected = b - a;
            let mut out = String::with_capacity(expected);
            let mut space = false;
            let mut previous = '\0';
            for ch in decoded.chars() {
                if is_projection_space(ch) {
                    space = !out.is_empty();
                } else {
                    if space && !(is_projection_cjk(previous) && is_projection_cjk(ch)) {
                        out.push(' ');
                    }
                    space = false;
                    previous = ch;
                    out.push(ch);
                }
            }
            // A collapsed inter-run space belongs to the following node.
            if out.len() + 1 == expected {
                out.insert(0, ' ');
            }
            if out.len() != expected {
                return Err(Error::format("Chapter text changed after indexing"));
            }
            peak += out.capacity();
            out
        } else {
            decoded
        };
        self.stats.peak = self.stats.peak.max(peak);
        Ok(result)
    }
}

fn read_some(
    source: &mut dyn ChapterSource,
    buf: &mut [u8],
    control: Option<&Control<'_>>,
) -> Result<usize> {
    check_cancelled(control)?;
    let got = source.read_chunk(buf, control)?;
    if got == 0 || got > buf.len() {
        return Err(Error::io("Invalid chapter stream length"));
    }
    Ok(got)
}

fn decode(bytes: &[u8]) -> Result<String> {
    if !bytes.iter().any(|b| matches!(b, b'<' | b'&' | b'\r')) {
        return std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| Error::encoding("Invalid chapter UTF-8"));
    }
    let mut reader = Reader::from_reader(bytes);
    let mut text = String::with_capacity(bytes.len());
    loop {
        match reader
            .read_event()
            .map_err(|e| map_xml_error(e, "Malformed indexed chapter text"))?
        {
            Event::Text(t) => text.push_str(
                &t.xml10_content()
                    .map_err(|_| Error::encoding("Invalid chapter text"))?,
            ),
            Event::CData(t) => text.push_str(
                &t.decode()
                    .map_err(|_| Error::encoding("Invalid CDATA text"))?,
            ),
            Event::GeneralRef(r) => text.push(decode_reference(&r)?),
            Event::Comment(_) | Event::PI(_) => {}
            Event::Eof => break,
            _ => return Err(Error::format("Indexed text changed to markup")),
        }
    }
    Ok(text)
}

/// An XML replay cursor. Sequential windows share the same decompressor.
/// Backwards seeks reopen the source through the caller's factory.
pub struct ChapterTextReader {
    source: Option<Box<dyn ChapterSource>>,
    window: Window,
}
impl ChapterTextReader {
    /// Construct an empty replay cache for a bounded workspace.
    pub fn new(target: usize, budget: usize) -> Result<Self> {
        Ok(Self {
            source: None,
            window: Window::new(target, budget)?,
        })
    }
    /// Current retained bytes, high-water mark and cache turnover.
    pub fn stats(&self) -> TextWindowStats {
        self.window.stats
    }

    /// Share the workspace with a layout continuation, evicting an old
    /// replay buffer when its retained capacity would no longer fit.
    pub fn set_workspace(&mut self, available: usize) -> Result<()> {
        if available < 8192 {
            return Err(Error::limit("Not enough space for chapter input"));
        }
        if self.window.bytes.capacity() > available {
            self.window.reset();
            self.source = None;
        }
        self.window.budget = available;
        Ok(())
    }
    /// Read one raw or whitespace-normalized XML text node.
    pub fn text(
        &mut self,
        index: &ChapterIndex,
        node: usize,
        projected: bool,
        open: impl FnOnce() -> Result<Box<dyn ChapterSource>>,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        if index.kind(node) != Some(NodeKind::Text) {
            return Err(Error::argument("Expected chapter text node"));
        }
        let (start, end) = index.source_range(node).unwrap();
        if self.source.is_none() || start < self.window.origin {
            self.source = None;
            self.window.reset();
            self.source = Some(open()?);
        }
        if let Err(error) = self.window.fill(
            self.source.as_deref_mut().unwrap(),
            index.source_bytes(),
            start,
            end,
            control,
        ) {
            self.source = None;
            self.window.reset();
            return Err(error);
        }
        self.window.text(index, node, projected)
    }
}

/// Visit a projected selection in forward order, including block separators.
pub fn visit_text(
    index: &ChapterIndex,
    start: usize,
    end: usize,
    mut load: impl FnMut(usize) -> Result<String>,
    mut sink: impl FnMut(&str) -> Result<()>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if start > end || end > index.text_size() {
        return Err(Error::argument("Invalid text selection"));
    }
    check_cancelled(control)?;
    let mut at = start;
    for i in 2..index.node_count() {
        if i.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        if index.kind(i) != Some(NodeKind::Text) {
            continue;
        }
        let Some((a, b)) = index.projected_range(i) else {
            continue;
        };
        if a == b || b <= start {
            continue;
        }
        if at < a && at < end {
            if a - at != 1 {
                return Err(Error::format("Invalid chapter projection gap"));
            }
            sink("\n")?;
            at += 1;
        }
        if a >= end {
            break;
        }
        let text = load(i)?;
        let hi = b.min(end);
        let segment = text
            .get(at - a..hi - a)
            .ok_or_else(|| Error::argument("Selection splits a UTF-8 scalar"))?;
        let mut from = 0;
        while from < segment.len() {
            check_cancelled(control)?;
            let mut to = (from + 32768).min(segment.len());
            while !segment.is_char_boundary(to) {
                to -= 1;
            }
            sink(&segment[from..to])?;
            from = to;
        }
        at = hi;
        if at == end {
            break;
        }
    }
    if at != end {
        return Err(Error::format("Incomplete chapter projection"));
    }
    Ok(())
}

pub(super) fn read_projected(
    index: &ChapterIndex,
    source: &mut dyn ChapterSource,
    start: usize,
    end: usize,
    budget: usize,
    sink: impl FnMut(&str) -> Result<()>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let mut window = Window::new(32768, budget)?;
    visit_text(
        index,
        start,
        end,
        |node| {
            let (a, b) = index.source_range(node).unwrap();
            window.fill(source, index.source_bytes(), a, b, control)?;
            window.text(index, node, true)
        },
        sink,
        control,
    )
}
