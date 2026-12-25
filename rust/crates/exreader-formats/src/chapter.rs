// SPDX-License-Identifier: MIT

//! Bounded streaming XHTML chapter index, replay windows, and allocator-free
//! source plumbing mirroring `src/chapter_index.c` and `src/chapter_window.c`.

use std::io::{self, BufRead, BufReader, Read};
use std::sync::Arc;

use exreader_core::document::{
    Attribute, Chapter, Document, EPUB_NS, MAX_NODE_ATTRIBUTES, MAX_TREE_DEPTH, NodeKind, Resource,
    XML_NS, is_projection_boundary, is_projection_cjk, is_projection_space, local_name,
};
use exreader_core::error::{Control, Error, Limits, Result, Status, check_cancelled};
use exreader_core::source::ByteSource;
use exreader_core::text::has_token;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::archive::ZipMemberReader;

mod text_window;
pub use text_window::{ChapterTextReader, TextWindowStats, visit_text};

/// Streaming compressed chapter source used by the chapter index and window
/// parser. Implementations return `0` only at clean EOF; short positive reads
/// are permitted and cancellation is checked between reads.
pub trait ChapterSource {
    /// Read up to `buf.len()` decompressed XML bytes.
    fn read_chunk(&mut self, buf: &mut [u8], control: Option<&Control<'_>>) -> Result<usize>;
}

/// In-memory chapter source with configurable per-read chunk size and optional
/// failure injection for source/error-path tests.
pub struct SliceChapterSource {
    data: Vec<u8>,
    pos: usize,
    chunk: usize,
    reads: usize,
    fail_after: Option<usize>,
}

impl SliceChapterSource {
    /// Wrap bytes, yielding at most `chunk` bytes per read.
    pub fn new(data: impl Into<Vec<u8>>, chunk: usize) -> Self {
        Self {
            data: data.into(),
            pos: 0,
            chunk: chunk.max(1),
            reads: 0,
            fail_after: None,
        }
    }

    /// Fail the read at 0-based call index `fail_at` with `Status::Io`.
    #[must_use]
    pub fn with_fail_after(mut self, fail_at: Option<usize>) -> Self {
        self.fail_after = fail_at;
        self
    }

    /// Bytes delivered to callers so far.
    pub fn delivered(&self) -> usize {
        self.pos
    }

    /// Number of read calls made.
    pub fn reads(&self) -> usize {
        self.reads
    }
}

impl ChapterSource for SliceChapterSource {
    fn read_chunk(&mut self, buf: &mut [u8], control: Option<&Control<'_>>) -> Result<usize> {
        check_cancelled(control)?;
        if self.fail_after == Some(self.reads) {
            self.reads += 1;
            return Err(Error::io("Injected chapter source failure"));
        }
        self.reads += 1;
        if self.pos >= self.data.len() || buf.is_empty() {
            return Ok(0);
        }
        let n = (self.data.len() - self.pos).min(buf.len()).min(self.chunk);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Bounded chapter source over an immutable seekable [`ByteSource`], retrying
/// short reads from the host callback.
pub struct ByteSourceChapterSource {
    source: Arc<dyn ByteSource>,
    pos: u64,
    chunk: usize,
}

impl ByteSourceChapterSource {
    /// Wrap a seekable source and limit each read callback request to `chunk`.
    pub fn new(source: Arc<dyn ByteSource>, chunk: usize) -> Self {
        Self {
            source,
            pos: 0,
            chunk: chunk.max(1),
        }
    }
}

impl ChapterSource for ByteSourceChapterSource {
    fn read_chunk(&mut self, buf: &mut [u8], control: Option<&Control<'_>>) -> Result<usize> {
        check_cancelled(control)?;
        let size = self.source.size();
        if self.pos >= size || buf.is_empty() {
            return Ok(0);
        }
        let want = (size - self.pos)
            .min(buf.len() as u64)
            .min(self.chunk as u64) as usize;
        let mut done = 0usize;
        while done < want {
            check_cancelled(control)?;
            let n = self
                .source
                .read_at(self.pos + done as u64, &mut buf[done..want])?;
            if n == 0 {
                return Err(Error::io("Unexpected EOF before advertised source size"));
            }
            if n > want - done {
                return Err(Error::io("Source returned more bytes than requested"));
            }
            done += n;
        }
        self.pos += done as u64;
        Ok(done)
    }
}

pub(crate) struct ZipChapterSource(pub(crate) ZipMemberReader);

impl ChapterSource for ZipChapterSource {
    fn read_chunk(&mut self, buf: &mut [u8], control: Option<&Control<'_>>) -> Result<usize> {
        check_cancelled(control)?;
        self.0.read(buf)
    }
}

const SOURCE_READ_BUFFER: usize = 32 * 1024;
const NO_NODE: usize = usize::MAX;

// Nodes and offsets are bounded by MAX_NODES and MAX_INPUT respectively.
// Keep optional indices to one word even on a 64-bit host.
#[derive(Debug, Clone, Copy)]
struct Slot(u32);

impl Slot {
    const EMPTY: Self = Self(u32::MAX);
    fn new(value: usize) -> Self {
        debug_assert!(value < u32::MAX as usize);
        Self(value as u32)
    }
    fn get(self) -> Option<usize> {
        (self.0 != u32::MAX).then_some(self.0 as usize)
    }
}

#[derive(Debug, Clone)]
struct IndexEntry {
    parent: Slot,
    first_child: Slot,
    next_sibling: Slot,
    last_child: Slot,
    start: Slot,
    end: Slot,
    source_start: usize,
    source_end: usize,
    kind: NodeKind,
    name_id: Slot,
    attributes: Box<[Attribute]>,
}

struct MemoryTracker {
    budget: usize,
    live: usize,
    peak: usize,
}

impl MemoryTracker {
    fn new(budget: usize, base: usize) -> Result<Self> {
        if base > budget {
            return Err(Error::limit("Chapter budget is too small"));
        }
        Ok(Self {
            budget,
            live: base,
            peak: base,
        })
    }

    fn charge(&mut self, bytes: usize, label: &str) -> Result<()> {
        let next = self
            .live
            .checked_add(bytes)
            .ok_or_else(|| Error::limit("Chapter budget overflow"))?;
        if next > self.budget {
            return Err(Error::limit(format!(
                "Chapter exceeds workspace budget: {label}"
            )));
        }
        self.live = next;
        self.peak = self.peak.max(self.live);
        Ok(())
    }

    fn replace(&mut self, old: usize, new: usize, label: &str) -> Result<()> {
        let overlap = self
            .live
            .checked_add(new)
            .ok_or_else(|| Error::limit("Chapter budget overflow"))?;
        if overlap > self.budget {
            return Err(Error::limit(format!(
                "Chapter exceeds workspace budget: {label}"
            )));
        }
        self.peak = self.peak.max(overlap);
        self.live = self.live - old + new;
        Ok(())
    }
}

/// Compact streaming index of one XHTML chapter. Nodes retain stable preorder
/// IDs, projected UTF-8 ranges, source byte spans, names, and attributes;
/// decoded body text is loaded only into bounded windows.
#[derive(Debug)]
pub struct ChapterIndex {
    entries: Vec<IndexEntry>,
    names: Vec<String>,
    style_texts: Vec<(usize, String)>,
    text_size: usize,
    memory_bytes: usize,
    peak_bytes: usize,
    source_bytes: usize,
    checksum: u32,
}

impl ChapterIndex {
    pub(crate) fn entry_len(&self) -> usize {
        self.entries.len()
    }

    /// Parse a chapter from a streaming source under a strict byte budget.
    pub fn parse(
        source: &mut dyn ChapterSource,
        budget: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let base = std::mem::size_of::<Self>() + SOURCE_READ_BUFFER;
        let tracker = MemoryTracker::new(budget, base)?;
        let mut builder = IndexBuilder::new(tracker)?;
        let mut reader = SourceReader::new(source, control);
        let parse_result = {
            let mut xml = Reader::from_reader(BufReader::with_capacity(8192, &mut reader).take(0));
            xml.config_mut().trim_text(false);
            xml.config_mut().check_end_names = true;
            xml.config_mut().enable_all_checks(true);
            builder.parse_events(&mut xml, control)
        };
        if let Err(err) = parse_result {
            if let Some(source_err) = reader.pending.take() {
                return Err(source_err);
            }
            return Err(err);
        }
        builder.finish(reader.hash.finalize(), control)
    }

    /// Number of indexed nodes, including synthetic Document and Chapter roots.
    pub fn node_count(&self) -> usize {
        self.entries.len()
    }

    /// Normalized projected UTF-8 extent.
    pub fn text_size(&self) -> usize {
        self.text_size
    }

    /// Total bytes consumed from the XML source.
    pub fn source_bytes(&self) -> usize {
        self.source_bytes
    }

    /// Retained index bytes, including owned capacities.
    pub fn memory_bytes(&self) -> usize {
        self.memory_bytes
    }

    /// Peak parse workspace bytes observed while building this index.
    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }

    /// Parent node index (`None` for the Document root).
    pub fn parent(&self, node: usize) -> Option<usize> {
        self.entries.get(node).and_then(|entry| entry.parent.get())
    }

    /// First child of `node`.
    pub fn first_child(&self, node: usize) -> Option<usize> {
        self.entries
            .get(node)
            .and_then(|entry| entry.first_child.get())
    }

    /// Next sibling of `node`.
    pub fn next_sibling(&self, node: usize) -> Option<usize> {
        self.entries
            .get(node)
            .and_then(|entry| entry.next_sibling.get())
    }

    /// Semantic node kind.
    pub fn kind(&self, node: usize) -> Option<NodeKind> {
        self.entries.get(node).map(|entry| entry.kind)
    }

    /// Expanded XML or host name (`URI|local` when namespaced).
    pub fn name(&self, node: usize) -> Option<&str> {
        let entry = self.entries.get(node)?;
        entry
            .name_id
            .get()
            .and_then(|id| self.names.get(id))
            .map(String::as_str)
    }

    /// Attributes attached to `node`.
    pub fn attributes(&self, node: usize) -> &[Attribute] {
        self.entries
            .get(node)
            .map_or(&[], |entry| entry.attributes.as_ref())
    }

    /// Attribute value by exact expanded name.
    pub fn attribute(&self, node: usize, name: &str) -> Option<&str> {
        self.attributes(node)
            .iter()
            .find(|attr| attr.name == name)
            .map(|attr| attr.value.as_str())
    }

    /// Projected UTF-8 byte range for `node`, when it contributes visible text.
    pub fn projected_range(&self, node: usize) -> Option<(usize, usize)> {
        let entry = self.entries.get(node)?;
        Some((entry.start.get()?, entry.end.get()?))
    }

    /// Source byte span `[start, end)` for `node`.
    pub fn source_range(&self, node: usize) -> Option<(usize, usize)> {
        let entry = self.entries.get(node)?;
        Some((entry.source_start, entry.source_end))
    }

    /// Raw CSS text captured for a `<style>` text node.
    pub fn style_text(&self, node: usize) -> Option<&str> {
        self.style_texts
            .iter()
            .find(|(id, _)| *id == node)
            .map(|(_, text)| text.as_str())
    }

    /// Find the visible text node covering projected byte offset `offset`.
    pub fn text_node_at(&self, offset: usize) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (i, entry) in self.entries.iter().enumerate().skip(2) {
            if entry.kind != NodeKind::Text {
                continue;
            }
            let (Some(start), Some(end)) = (entry.start.get(), entry.end.get()) else {
                continue;
            };
            if start <= offset && offset < end && (best.is_none() || end - start < best.unwrap().1)
            {
                best = Some((i, end - start));
            }
        }
        best.map(|(i, _)| i)
    }

    /// First text node whose projected range ends after `offset`.
    pub fn next_text_node(&self, offset: usize) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (i, entry) in self.entries.iter().enumerate().skip(2) {
            if entry.kind != NodeKind::Text {
                continue;
            }
            if let (Some(_start), Some(end)) = (entry.start.get(), entry.end.get())
                && end > offset
                && best.is_none_or(|(_, b)| end < b)
            {
                best = Some((i, end));
            }
        }
        best.map(|(i, _)| i)
    }

    /// Build a text-less DOM skeleton carrying index names, attributes, source
    /// ranges, chapter metadata, and raw CSS for style cascades.
    pub fn skeleton_document(&self, metadata: &Document) -> Result<Document> {
        let mut doc = Document::new_empty(metadata.format);
        doc.title.clone_from(&metadata.title);
        doc.language.clone_from(&metadata.language);
        doc.page_progression = metadata.page_progression;
        doc.spread_none = metadata.spread_none;
        doc.has_ncx = metadata.has_ncx;
        doc.ncx_resource = metadata.ncx_resource;
        doc.resources = metadata
            .resources
            .iter()
            .map(|r| Resource {
                id: r.id.clone(),
                path: r.path.clone(),
                media_type: r.media_type.clone(),
                properties: r.properties.clone(),
                data: None,
            })
            .collect();
        if let Some(loader) = metadata.resource_loader() {
            doc.set_resource_loader(loader);
        }
        doc.push_node(None, None, NodeKind::Document, None, None)?;
        let chapter_meta = metadata.chapters.first();
        doc.chapters.push(Chapter {
            id: chapter_meta.map_or_else(String::new, |c| c.id.clone()),
            path: chapter_meta.map_or_else(String::new, |c| c.path.clone()),
            root: 1,
            resource: chapter_meta.and_then(|c| c.resource),
            in_spine: true,
            linear: true,
        });
        doc.push_node(Some(0), Some(0), NodeKind::Chapter, None, None)?;
        for node in 2..self.entries.len() {
            let entry = &self.entries[node];
            let parent = if entry.parent.get() == Some(1) {
                Some(1)
            } else {
                entry.parent.get()
            };
            let parent = match parent {
                Some(p) if p < node && p < doc.nodes.len() => Some(p),
                _ => Some(1),
            };
            let kind = entry.kind;
            let name = self.name(node).map(str::to_owned);
            let text = if kind == NodeKind::Text {
                self.style_text(node).map(str::to_owned)
            } else {
                None
            };
            let idx = doc.push_node(parent, Some(0), kind, name, text)?;
            doc.nodes[idx].attributes = entry.attributes.to_vec();
            doc.nodes[idx].start = entry.start.get();
            doc.nodes[idx].end = entry.end.get();
        }
        Ok(doc)
    }

    /// Reconstruct a bounded local DOM window `[first, last)` from a fresh
    /// streaming pass over the source.
    #[allow(clippy::too_many_arguments)]
    pub fn load_window(
        &self,
        metadata: &Document,
        first: usize,
        last: usize,
        projection: bool,
        source: &mut dyn ChapterSource,
        budget: usize,
        control: Option<&Control<'_>>,
    ) -> Result<ChapterWindow> {
        let base = std::mem::size_of::<ChapterWindow>() + SOURCE_READ_BUFFER + 4096;
        let tracker = MemoryTracker::new(budget, base)?;
        let mut builder =
            WindowBuilder::new(self, metadata, first, last, projection, budget, tracker)?;
        let mut reader = SourceReader::new(source, control);
        let parse_result = {
            let mut xml = Reader::from_reader(BufReader::with_capacity(8192, &mut reader).take(0));
            xml.config_mut().trim_text(false);
            xml.config_mut().check_end_names = true;
            xml.config_mut().enable_all_checks(true);
            builder.parse_events(&mut xml, control)
        };
        if let Err(err) = parse_result {
            if let Some(source_err) = reader.pending.take() {
                return Err(source_err);
            }
            return Err(err);
        }
        builder.finish(control)
    }

    /// Stream normalized UTF-8 from a single forward pass. The source
    /// must point at the start of the same chapter used by the index.
    #[allow(clippy::too_many_arguments)]
    pub fn read_projected_text(
        &self,
        _metadata: &Document,
        start: usize,
        end: usize,
        projection: bool,
        source: &mut dyn ChapterSource,
        budget: usize,
        sink: impl FnMut(&str) -> Result<()>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if !projection {
            return Err(Error::argument("Text reads require projection"));
        }
        text_window::read_projected(self, source, start, end, budget, sink, control)
    }

    /// Validate a replay and visit sequential style windows with complete
    /// stylesheet declarations. Opens the decompressed input exactly twice.
    /// A visitor error or cancellation stops decoding immediately.
    pub fn visit_windows<S: ChapterSource>(
        &self,
        metadata: &Document,
        batch: usize,
        mut open: impl FnMut() -> Result<S>,
        budget: usize,
        control: Option<&Control<'_>>,
        mut visitor: impl FnMut(&ChapterWindow) -> Result<()>,
    ) -> Result<()> {
        if batch == 0 {
            return Err(Error::argument("Empty chapter batch"));
        }
        let available = budget
            .checked_sub(SOURCE_READ_BUFFER)
            .ok_or_else(|| Error::limit("Chapter visitor exceeds workspace"))?;
        let mut buffer = vec![0u8; SOURCE_READ_BUFFER];
        for emit in [false, true] {
            check_cancelled(control)?;
            let mut source = open()?;
            let mut hash = crc32fast::Hasher::new();
            let mut read = 0;
            let mut first = 0;
            loop {
                check_cancelled(control)?;
                let n = source.read_chunk(&mut buffer, control)?;
                if n > buffer.len() {
                    return Err(Error::io("Invalid chapter source read"));
                }
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
                read += n;
                if read > self.source_bytes {
                    return Err(Error::format("Chapter source changed"));
                }
                while emit && first < self.node_count() {
                    let last = first.saturating_add(batch).min(self.node_count());
                    if self.entries[last - 1].source_start >= read {
                        break;
                    }
                    let mut view = self.style_window(metadata, first, last, available, control)?;
                    view.peak_bytes += SOURCE_READ_BUFFER;
                    visitor(&view)?;
                    first = last;
                }
            }
            if read != self.source_bytes
                || hash.finalize() != self.checksum
                || (emit && first != self.node_count())
            {
                return Err(Error::format("Chapter source changed during replay"));
            }
        }
        Ok(())
    }

    /// Build a bounded style-cascade view, retaining ancestor chains and
    /// document-wide stylesheet declarations in source order.
    pub fn style_window(
        &self,
        metadata: &Document,
        first: usize,
        last: usize,
        budget: usize,
        control: Option<&Control<'_>>,
    ) -> Result<ChapterWindow> {
        check_cancelled(control)?;
        if first > last || last > self.node_count() {
            return Err(Error::argument("Invalid style batch"));
        }
        let mut tracker = MemoryTracker::new(budget, std::mem::size_of::<ChapterWindow>())?;
        tracker.charge(self.node_count(), "style selection")?;
        let mut selected = vec![false; self.node_count()];
        selected[0..2].fill(true);
        selected[first..last].fill(true);
        let mut declaration_end = 0;
        for (i, keep) in selected.iter_mut().enumerate().skip(2) {
            if self
                .name(i)
                .is_some_and(|n| matches!(local_name(n), "style" | "link"))
            {
                let end = self.source_range(i).unwrap().1;
                declaration_end = declaration_end.max(end);
            }
            if self.entries[i].source_start < declaration_end {
                *keep = true;
            }
        }
        for i in (2..self.node_count()).rev() {
            if selected[i] {
                selected[self.parent(i).unwrap()] = true;
            }
        }
        let count = selected.iter().filter(|&&x| x).count();
        tracker.charge(
            count
                * (std::mem::size_of::<usize>()
                    + std::mem::size_of::<exreader_core::document::DocNode>()
                    + 2 * std::mem::size_of::<Option<usize>>()),
            "style view",
        )?;
        let mut document = Document::new_empty(metadata.format);
        document.title.clone_from(&metadata.title);
        document.language.clone_from(&metadata.language);
        document.resources.clone_from(&metadata.resources);
        document.chapters.clone_from(&metadata.chapters);
        if let Some(loader) = metadata.resource_loader() {
            document.set_resource_loader(loader);
        }
        tracker.charge(document.memory_size(), "style metadata")?;
        let mut global_nodes = Vec::with_capacity(count);
        document.nodes.reserve_exact(count);
        for (i, selected) in selected.into_iter().enumerate() {
            if !selected {
                continue;
            }
            let parent = self
                .parent(i)
                .map(|j| global_nodes.binary_search(&j).expect("ancestor selected"));
            let name = self.name(i);
            let text = self.style_text(i);
            let attrs = self.attributes(i);
            tracker.charge(
                name.map_or(0, str::len)
                    + text.map_or(0, str::len)
                    + std::mem::size_of_val(attrs)
                    + attrs
                        .iter()
                        .map(|a| a.name.len() + a.value.len())
                        .sum::<usize>(),
                "style attributes",
            )?;
            let id = document.push_node(
                parent,
                (i != 0).then_some(0),
                self.entries[i].kind,
                name.map(str::to_owned),
                text.map(str::to_owned),
            )?;
            document.nodes[id].attributes = attrs.to_vec();
            document.nodes[id].start = self.entries[i].start.get();
            document.nodes[id].end = self.entries[i].end.get();
            global_nodes.push(i);
        }
        let memory_bytes =
            document.memory_size() + global_nodes.capacity() * std::mem::size_of::<usize>();
        if memory_bytes > budget {
            return Err(Error::limit("Style view exceeds budget"));
        }
        Ok(ChapterWindow {
            document,
            global_nodes,
            first,
            last,
            text_base: 0,
            memory_bytes,
            peak_bytes: tracker.peak.max(memory_bytes),
        })
    }
}

/// Reconstructed bounded chapter window mirroring `exr_chapter_window`.
pub struct ChapterWindow {
    /// Local document containing only the selected range, ancestors, and CSS declarations.
    pub document: Document,
    /// Local node index to stable chapter-global node index.
    pub global_nodes: Vec<usize>,
    /// Projected text origin for documents with a leading projection newline.
    pub text_base: usize,
    /// Live retained bytes for the window document and mapping.
    pub memory_bytes: usize,
    /// Peak workspace bytes observed while loading the window.
    pub peak_bytes: usize,
    /// First selected global node.
    pub first: usize,
    /// Exclusive last selected global node.
    pub last: usize,
}

impl std::fmt::Debug for ChapterWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChapterWindow")
            .field("nodes", &self.document.nodes().len())
            .field("text_base", &self.text_base)
            .field("memory_bytes", &self.memory_bytes)
            .finish_non_exhaustive()
    }
}

struct SourceReader<'a, 'c> {
    source: &'a mut dyn ChapterSource,
    control: Option<&'a Control<'c>>,
    pending: Option<Error>,
    hash: crc32fast::Hasher,
}

impl<'a, 'c> SourceReader<'a, 'c> {
    fn new(source: &'a mut dyn ChapterSource, control: Option<&'a Control<'c>>) -> Self {
        Self {
            source,
            control,
            pending: None,
            hash: crc32fast::Hasher::new(),
        }
    }
}

impl Read for SourceReader<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_some() {
            return Err(io::Error::other("pending chapter source failure"));
        }
        match self.source.read_chunk(buf, self.control) {
            Ok(n) if n <= buf.len() => {
                self.hash.update(&buf[..n]);
                Ok(n)
            }
            Ok(_) => {
                self.pending = Some(Error::io("Chapter source returned too many bytes"));
                Err(io::Error::other("invalid chapter source read"))
            }
            Err(err) => {
                self.pending = Some(err);
                Err(io::Error::other("chapter source failure"))
            }
        }
    }
}

fn read_text_chunk(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> Result<bool> {
    loop {
        let chunk = reader.fill_buf().map_err(|e| Error::io(e.to_string()))?;
        if chunk.is_empty() || matches!(chunk[0], b'<' | b'&') {
            break;
        }
        let take = if buf.len() < 8188 {
            chunk.len().min(8188 - buf.len())
        } else if buf.ends_with(b"\r") {
            if chunk[0] != b'\n' {
                break;
            }
            1
        } else {
            match std::str::from_utf8(buf) {
                Ok(_) => break,
                Err(err) if err.error_len().is_none() && buf.len() < 8192 => 1,
                Err(_) => return Err(Error::encoding("Invalid UTF-8 chapter text")),
            }
        };
        let len = chunk[..take]
            .iter()
            .position(|&b| matches!(b, b'<' | b'&'))
            .unwrap_or(take);
        buf.extend_from_slice(&chunk[..len]);
        reader.consume(len);
        if buf.len() >= 8188 && !buf.ends_with(b"\r") && std::str::from_utf8(buf).is_ok() {
            break;
        }
    }
    Ok(!buf.is_empty())
}

struct IndexFrame {
    node: usize,
    hidden: bool,
    boundary: bool,
    first: Option<usize>,
    end: usize,
    text_node: Option<usize>,
    in_style: bool,
}

struct IndexBuilder {
    entries: Vec<IndexEntry>,
    entry_cap: usize,
    names: Vec<String>,
    name_cap: usize,
    style_texts: Vec<(usize, String)>,
    style_cap: usize,
    text_size: usize,
    block_active: bool,
    pending_space: bool,
    previous: char,
    stack: Vec<IndexFrame>,
    ns_scopes: Vec<Vec<(String, Option<String>)>>,
    tracker: MemoryTracker,
    source_bytes: usize,
    raw_style: String,
}

impl IndexBuilder {
    fn new(tracker: MemoryTracker) -> Result<Self> {
        let mut builder = Self {
            entries: Vec::new(),
            entry_cap: 0,
            names: Vec::new(),
            name_cap: 0,
            style_texts: Vec::new(),
            style_cap: 0,
            text_size: 0,
            block_active: false,
            pending_space: false,
            previous: '\0',
            stack: Vec::new(),
            ns_scopes: Vec::new(),
            tracker,
            source_bytes: 0,
            raw_style: String::new(),
        };
        // Synthetic Document and Chapter roots.
        builder.push_entry(IndexEntry {
            parent: Slot::EMPTY,
            first_child: Slot::EMPTY,
            next_sibling: Slot::EMPTY,
            last_child: Slot::EMPTY,
            start: Slot::new(0),
            end: Slot::new(0),
            source_start: 0,
            source_end: 0,
            kind: NodeKind::Document,
            name_id: Slot::EMPTY,
            attributes: Box::new([]),
        })?;
        builder.push_entry(IndexEntry {
            parent: Slot::new(0),
            first_child: Slot::EMPTY,
            next_sibling: Slot::EMPTY,
            last_child: Slot::EMPTY,
            start: Slot::EMPTY,
            end: Slot::EMPTY,
            source_start: 0,
            source_end: 0,
            kind: NodeKind::Chapter,
            name_id: Slot::EMPTY,
            attributes: Box::new([]),
        })?;
        builder.stack.push(IndexFrame {
            node: 1,
            hidden: false,
            boundary: true,
            first: None,
            end: 0,
            text_node: None,
            in_style: false,
        });
        builder.ns_scopes.push(vec![(
            "xml".to_owned(),
            Some("http://www.w3.org/XML/1998/namespace".to_owned()),
        )]);
        Ok(builder)
    }

    fn push_entry(&mut self, entry: IndexEntry) -> Result<usize> {
        let id = self.entries.len();
        if id >= Limits::MAX_NODES {
            return Err(Error::limit("Chapter node limit exceeded"));
        }
        if id == self.entry_cap {
            let next_cap = if self.entry_cap == 0 {
                64
            } else {
                self.entry_cap
                    .checked_add((self.entry_cap / 2).max(64))
                    .ok_or_else(|| Error::limit("Chapter capacity overflow"))?
            };
            let old_bytes = self.entry_cap * std::mem::size_of::<IndexEntry>();
            let new_bytes = next_cap * std::mem::size_of::<IndexEntry>();
            self.tracker
                .replace(old_bytes, new_bytes, "chapter index nodes")?;
            self.entries
                .try_reserve_exact(next_cap - self.entry_cap)
                .map_err(|_| Error::new(Status::Memory, "Chapter index allocation failed"))?;
            self.entry_cap = next_cap;
        }
        let parent = entry.parent.get();
        self.entries.push(entry);
        if let Some(p) = parent {
            let previous = self.entries[p].last_child.get();
            if let Some(prev) = previous {
                self.entries[prev].next_sibling = Slot::new(id);
            } else {
                self.entries[p].first_child = Slot::new(id);
            }
            self.entries[p].last_child = Slot::new(id);
        }
        Ok(id)
    }

    fn intern_name(&mut self, name: &str) -> Result<usize> {
        if let Some(id) = self.names.iter().position(|n| n == name) {
            return Ok(id);
        }
        if self.names.len() == self.name_cap {
            let next_cap = if self.name_cap == 0 {
                32
            } else {
                self.name_cap * 2
            };
            let old_bytes = self.name_cap * std::mem::size_of::<String>();
            let new_bytes = next_cap * std::mem::size_of::<String>();
            self.tracker
                .replace(old_bytes, new_bytes, "chapter index names")?;
            self.names
                .try_reserve_exact(next_cap - self.name_cap)
                .map_err(|_| Error::new(Status::Memory, "Chapter name allocation failed"))?;
            self.name_cap = next_cap;
        }
        let heap = name.len() + 1;
        self.tracker.charge(heap, "chapter index names")?;
        let id = self.names.len();
        self.names.push(name.to_owned());
        Ok(id)
    }

    fn charge_attributes(&mut self, attrs: &[Attribute]) -> Result<()> {
        let mut bytes = std::mem::size_of_val(attrs);
        for attr in attrs {
            bytes = bytes
                .checked_add(attr.name.len() + 1)
                .and_then(|v| v.checked_add(attr.value.len() + 1))
                .ok_or_else(|| Error::limit("Chapter attributes overflow"))?;
        }
        self.tracker.charge(bytes, "chapter index attributes")
    }

    fn parse_events<R: BufRead>(
        &mut self,
        reader: &mut Reader<io::Take<R>>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let mut buf = Vec::with_capacity(8192);
        let mut event_capacity = 8192;
        let mut skipped = 0;
        let mut events = 0usize;
        loop {
            if events.is_multiple_of(64) {
                check_cancelled(control)?;
            }
            events += 1;
            let before = reader.buffer_position() as usize + skipped;
            buf.clear();
            // quick-xml normally accumulates an entire character-data event.
            // Drain character data ourselves so the token allocation stays
            // bounded even if one element contains 100 MiB of uninterrupted text.
            reader.get_mut().set_limit(8192);
            if read_text_chunk(reader.get_mut(), &mut buf)? {
                skipped += buf.len();
                let s = std::str::from_utf8(&buf)
                    .map_err(|_| Error::encoding("Invalid UTF-8 chapter text"))?;
                let normalized;
                let text = if s.contains('\r') {
                    normalized = s.replace("\r\n", "\n").replace('\r', "\n");
                    normalized.as_str()
                } else {
                    s
                };
                self.text(text, before, before + buf.len())?;
                continue;
            }
            let limit = self
                .tracker
                .budget
                .saturating_sub(self.tracker.live)
                .clamp(8192, 1024 * 1024);
            reader.get_mut().set_limit(limit as u64);
            let event = reader.read_event_into(&mut buf);
            if reader.get_ref().limit() == 0 {
                return Err(Error::limit("XML markup exceeds chapter workspace"));
            }
            let event = event.map_err(|err| map_xml_error(err, "Chapter XML is invalid"))?;
            let after = reader.buffer_position() as usize + skipped;
            self.source_bytes = self.source_bytes.max(after);
            if self.source_bytes as u64 > Limits::MAX_INPUT {
                return Err(Error::limit("Chapter source exceeds streaming limit"));
            }
            let is_eof = matches!(&event, Event::Eof);
            match event {
                Event::Start(start) => {
                    self.start_element(&start, before, after, false)?;
                }
                Event::Empty(start) => {
                    self.start_element(&start, before, after, true)?;
                }
                Event::End(_) => {
                    self.end_element(after)?;
                }
                Event::Text(text) => {
                    let decoded = text.xml10_content().map_err(|err| {
                        Error::encoding(format!("Invalid chapter XML text: {err}"))
                    })?;
                    self.text(&decoded, before, after)?;
                }
                Event::CData(data) => {
                    let decoded = data
                        .decode()
                        .map_err(|err| Error::encoding(format!("Invalid CDATA text: {err}")))?;
                    self.text(&decoded, before, after)?;
                }
                Event::GeneralRef(reference) => {
                    let decoded = decode_reference(&reference)?;
                    let mut encoded = [0u8; 4];
                    self.text(decoded.encode_utf8(&mut encoded), before, after)?;
                }
                Event::DocType(doctype) => {
                    let raw = doctype
                        .decode()
                        .map_err(|_| Error::format("Invalid DOCTYPE declaration"))?;
                    if raw.to_ascii_uppercase().contains("ENTITY") {
                        return Err(Error::format("Chapter entity declarations are unsupported"));
                    }
                }
                Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::Eof => {}
            }
            if buf.capacity() > event_capacity {
                self.tracker
                    .charge(buf.capacity() - event_capacity, "XML token")?;
                event_capacity = buf.capacity();
            }
            if is_eof {
                break;
            }
        }
        Ok(())
    }

    fn start_element(
        &mut self,
        start: &BytesStart<'_>,
        before: usize,
        after: usize,
        empty: bool,
    ) -> Result<()> {
        self.flush_text()?;
        if self.stack.len() > MAX_TREE_DEPTH {
            return Err(Error::limit("Chapter XML depth exceeds limit"));
        }
        let qname = start.name();
        let raw_name = std::str::from_utf8(qname.as_ref())
            .map_err(|_| Error::encoding("Chapter XML name is not UTF-8"))?;
        let mut raw_attrs = Vec::new();
        for attr in start.attributes() {
            let attr =
                attr.map_err(|err| Error::format(format!("Invalid XML attribute: {err}")))?;
            let key = std::str::from_utf8(attr.key.as_ref())
                .map_err(|_| Error::encoding("XML attribute name is not UTF-8"))?
                .to_owned();
            let value = attr
                .unescape_value()
                .map_err(|err| Error::format(format!("Invalid XML attribute value: {err}")))?
                .into_owned();
            if raw_attrs.len() >= MAX_NODE_ATTRIBUTES * 2 {
                return Err(Error::limit(
                    "Chapter namespace or attribute limit exceeded",
                ));
            }
            raw_attrs.push((key, value));
        }
        let mut declarations = Vec::new();
        for (key, value) in &raw_attrs {
            if key == "xmlns" {
                declarations.push((String::new(), Some(value.clone())));
            } else if let Some(prefix) = key.strip_prefix("xmlns:") {
                if prefix.is_empty() {
                    return Err(Error::format("Invalid namespace declaration"));
                }
                declarations.push((
                    prefix.to_owned(),
                    (!value.is_empty()).then(|| value.clone()),
                ));
            }
        }
        self.ns_scopes.push(declarations);
        let expanded = resolve_element_name(raw_name, &self.ns_scopes)?;
        let local = local_name(&expanded).to_owned();
        if self.stack.len() == 1 && (local != "html" || self.entries[1].first_child.get().is_some())
        {
            return Err(Error::format("Chapter root must be html"));
        }
        let mut attrs = Vec::new();
        for (key, value) in raw_attrs {
            if key == "xmlns" || key.starts_with("xmlns:") {
                continue;
            }
            attrs.push(Attribute {
                name: resolve_attribute_name(&key, &self.ns_scopes)?,
                value,
            });
        }
        if attrs.len() > MAX_NODE_ATTRIBUTES {
            return Err(Error::limit("Chapter attribute count exceeds limit"));
        }
        for i in 0..attrs.len() {
            for j in (i + 1)..attrs.len() {
                if attrs[i].name == attrs[j].name {
                    return Err(Error::format("Duplicate expanded attribute"));
                }
            }
        }
        let mut kind = NodeKind::from_xml_name(&expanded);
        let epub_type = format!("{EPUB_NS}type");
        for attr in &attrs {
            if (attr.name == epub_type
                && (has_token(Some(&attr.value), "footnote")
                    || has_token(Some(&attr.value), "endnote")))
                || (attr.name == "role"
                    && (has_token(Some(&attr.value), "doc-footnote")
                        || has_token(Some(&attr.value), "doc-endnote")))
            {
                kind = NodeKind::Note;
            }
        }
        self.charge_attributes(&attrs)?;
        let parent_frame = self
            .stack
            .last()
            .ok_or_else(|| Error::format("Invalid chapter XML"))?;
        let parent = parent_frame.node;
        let hidden = parent_frame.hidden
            || matches!(
                local.as_str(),
                "head" | "script" | "style" | "template" | "object"
            )
            || attrs.iter().any(|a| a.name == "hidden");
        let boundary = is_projection_boundary(kind, &local);
        let in_style = parent_frame.in_style || local == "style";
        if !hidden && boundary {
            self.block_active = false;
            self.pending_space = false;
        }
        let name_id = self.intern_name(&expanded)?;
        let id = self.push_entry(IndexEntry {
            parent: Slot::new(parent),
            first_child: Slot::EMPTY,
            next_sibling: Slot::EMPTY,
            last_child: Slot::EMPTY,
            start: Slot::EMPTY,
            end: Slot::EMPTY,
            source_start: before,
            source_end: after,
            kind,
            name_id: Slot::new(name_id),
            attributes: attrs.into_boxed_slice(),
        })?;
        self.stack.push(IndexFrame {
            node: id,
            hidden,
            boundary,
            first: None,
            end: 0,
            text_node: None,
            in_style,
        });
        if empty {
            self.end_element(after)?;
        }
        Ok(())
    }

    fn end_element(&mut self, after: usize) -> Result<()> {
        self.flush_text()?;
        if self.stack.len() <= 1 {
            return Err(Error::format("Unexpected chapter closing element"));
        }
        let frame = self.stack.pop().unwrap();
        self.ns_scopes.pop();
        let entry = &mut self.entries[frame.node];
        entry.source_end = after;
        if !frame.hidden {
            if let Some(first) = frame.first {
                entry.start = Slot::new(first);
                entry.end = Slot::new(frame.end);
            } else {
                entry.start = Slot::new(self.text_size);
                entry.end = Slot::new(self.text_size);
            }
            let start = entry.start.get().unwrap_or(self.text_size);
            let end = entry.end.get().unwrap_or(self.text_size);
            self.propagate(frame.node, start, end);
        }
        if frame.boundary {
            self.block_active = false;
            self.pending_space = false;
        }
        Ok(())
    }

    fn propagate(&mut self, node: usize, start: usize, end: usize) {
        if end <= start {
            return;
        }
        let parent = self.entries[node].parent.get();
        if let Some(frame) = self.stack.last_mut()
            && Some(frame.node) == parent
        {
            if frame.first.is_none() {
                frame.first = Some(start);
            }
            frame.end = end;
        }
    }

    fn flush_text(&mut self) -> Result<()> {
        let Some(frame) = self.stack.last_mut() else {
            return Ok(());
        };
        let Some(node) = frame.text_node.take() else {
            return Ok(());
        };
        let hidden = frame.hidden;
        if !hidden {
            let entry = &mut self.entries[node];
            if entry.start.get().is_none() {
                entry.start = Slot::new(self.text_size);
            }
            entry.end = Slot::new(self.text_size);
            let start = entry.start.get().unwrap_or(self.text_size);
            let end = entry.end.get().unwrap_or(self.text_size);
            if frame.first.is_none() && end > start {
                frame.first = Some(start);
            }
            if end > start {
                frame.end = end;
            }
            let parent = entry.parent.get();
            let (first, fend) = (frame.first, frame.end);
            if let Some(parent_frame) = self
                .stack
                .len()
                .checked_sub(2)
                .and_then(|i| self.stack.get_mut(i))
                && Some(parent_frame.node) == parent
            {
                if parent_frame.first.is_none() && fend > first.unwrap_or(self.text_size) {
                    parent_frame.first = Some(first.unwrap_or(self.text_size));
                }
                if fend > parent_frame.end {
                    parent_frame.end = fend;
                }
            }
        }
        if !self.raw_style.is_empty() {
            let raw = std::mem::take(&mut self.raw_style);
            if self.style_texts.len() == self.style_cap {
                let next_cap = if self.style_cap == 0 {
                    4
                } else {
                    self.style_cap * 2
                };
                let old_bytes = self.style_cap * std::mem::size_of::<(usize, String)>();
                let new_bytes = next_cap * std::mem::size_of::<(usize, String)>();
                self.tracker
                    .replace(old_bytes, new_bytes, "chapter style text")?;
                self.style_cap = next_cap;
            }

            self.style_texts.push((node, raw));
        }
        Ok(())
    }

    fn text(&mut self, text: &str, before: usize, after: usize) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if self.stack.len() == 1 {
            if text.trim_start_matches('\u{feff}').trim().is_empty() {
                return Ok(());
            }
            return Err(Error::format("Text outside chapter root"));
        }
        let frame_index = self.stack.len().saturating_sub(1);
        let frame_node = self.stack[frame_index].node;
        let hidden = self.stack[frame_index].hidden;
        let in_style = self.stack[frame_index].in_style;
        if self.stack[frame_index].text_node.is_none() {
            let id = self.push_entry(IndexEntry {
                parent: Slot::new(frame_node),
                first_child: Slot::EMPTY,
                next_sibling: Slot::EMPTY,
                last_child: Slot::EMPTY,
                start: Slot::EMPTY,
                end: Slot::EMPTY,
                source_start: before,
                source_end: after,
                kind: NodeKind::Text,
                name_id: Slot::EMPTY,
                attributes: Box::new([]),
            })?;
            self.stack[frame_index].text_node = Some(id);
        } else if let Some(id) = self.stack[frame_index].text_node {
            self.entries[id].source_end = after;
        }
        let text_node = self.stack[frame_index].text_node.unwrap();
        if in_style {
            if self.raw_style.len() + text.len() > 4 * 1024 * 1024 {
                return Err(Error::limit("Chapter style text exceeds budget"));
            }
            let need = self.raw_style.len() + text.len();
            if need > self.raw_style.capacity() {
                let next = need.max(self.raw_style.capacity() * 2);
                self.tracker
                    .replace(self.raw_style.capacity(), next, "chapter style text")?;
                self.raw_style
                    .try_reserve_exact(next - self.raw_style.len())
                    .map_err(|_| Error::new(Status::Memory, "Style allocation failed"))?;
            }
            self.raw_style.push_str(text);
        }
        if hidden {
            return Ok(());
        }
        let mut text_size = self.text_size;
        let mut block_active = self.block_active;
        let mut pending_space = self.pending_space;
        let mut previous = self.previous;
        for ch in text.chars() {
            if is_projection_space(ch) {
                if block_active {
                    pending_space = true;
                }
                continue;
            }
            if !block_active {
                if text_size > 0 {
                    text_size += 1;
                }
                block_active = true;
            }
            if self.entries[text_node].start.get().is_none() {
                self.entries[text_node].start = Slot::new(text_size);
            }
            if pending_space && !(is_projection_cjk(previous) && is_projection_cjk(ch)) {
                text_size += 1;
            }
            pending_space = false;
            previous = ch;
            text_size = text_size
                .checked_add(ch.len_utf8())
                .ok_or_else(|| Error::limit("Chapter projection size overflow"))?;
            if text_size as u64 > Limits::MAX_INPUT {
                return Err(Error::limit("Chapter projection exceeds limit"));
            }
            self.entries[text_node].end = Slot::new(text_size);
        }
        self.text_size = text_size;
        self.block_active = block_active;
        self.pending_space = pending_space;
        self.previous = previous;
        Ok(())
    }

    fn finish(mut self, checksum: u32, control: Option<&Control<'_>>) -> Result<ChapterIndex> {
        check_cancelled(control)?;
        self.flush_text()?;
        if self.stack.len() != 1 || self.entries[1].first_child.get().is_none() {
            return Err(Error::format("Chapter XML is incomplete"));
        }
        if !self.raw_style.is_empty() {
            return Err(Error::format("Unclosed style declaration"));
        }
        let root_frame = self.stack.pop().unwrap();
        let total = self.text_size;
        if let Some(first) = root_frame.first {
            self.entries[1].start = Slot::new(first);
            self.entries[1].end = Slot::new(root_frame.end);
        } else {
            self.entries[1].start = Slot::new(total);
            self.entries[1].end = Slot::new(total);
        }
        self.entries[0].start = Slot::new(0);
        self.entries[0].end = Slot::new(total);
        self.entries[0].source_end = self.source_bytes;
        self.entries[1].source_end = self.source_bytes;

        let memory_bytes = self.entries.capacity() * std::mem::size_of::<IndexEntry>()
            + self.names.capacity() * std::mem::size_of::<String>()
            + self.names.iter().map(|n| n.len() + 1).sum::<usize>()
            + self.style_texts.capacity() * std::mem::size_of::<(usize, String)>()
            + self
                .style_texts
                .iter()
                .map(|(_, t)| t.capacity())
                .sum::<usize>()
            + self
                .entries
                .iter()
                .map(|e| {
                    std::mem::size_of_val(e.attributes.as_ref())
                        + e.attributes
                            .iter()
                            .map(|a| a.name.capacity() + a.value.capacity())
                            .sum::<usize>()
                })
                .sum::<usize>()
            + std::mem::size_of::<ChapterIndex>();
        let peak_bytes = self.tracker.peak.max(memory_bytes + SOURCE_READ_BUFFER);
        if peak_bytes > self.tracker.budget {
            return Err(Error::limit("Chapter index exceeds workspace"));
        }
        Ok(ChapterIndex {
            entries: self.entries,
            names: self.names,
            style_texts: self.style_texts,
            text_size: total,
            memory_bytes,
            peak_bytes,
            source_bytes: self.source_bytes,
            checksum,
        })
    }
}

fn map_xml_error(err: quick_xml::Error, context: &str) -> Error {
    match err {
        quick_xml::Error::Io(io_err) => {
            if io_err.kind() == io::ErrorKind::InvalidData {
                Error::format(format!("{context}: {io_err}"))
            } else {
                Error::io(format!("{context}: {io_err}"))
            }
        }
        other => Error::format(format!("{context}: {other}")),
    }
}

fn decode_reference(reference: &quick_xml::events::BytesRef<'_>) -> Result<char> {
    let raw =
        std::str::from_utf8(reference).map_err(|_| Error::format("Invalid character reference"))?;
    let cp = if let Some(hex) = raw.strip_prefix("#x").or_else(|| raw.strip_prefix("#X")) {
        u32::from_str_radix(hex, 16)
            .map_err(|_| Error::format("Invalid hexadecimal character reference"))?
    } else if let Some(dec) = raw.strip_prefix('#') {
        dec.parse::<u32>()
            .map_err(|_| Error::format("Invalid decimal character reference"))?
    } else {
        match raw {
            "amp" => u32::from(b'&'),
            "lt" => u32::from(b'<'),
            "gt" => u32::from(b'>'),
            "quot" => u32::from(b'"'),
            "apos" => u32::from(b'\''),
            _ => return Err(Error::format("Unknown XML entity reference")),
        }
    };
    char::from_u32(cp).ok_or_else(|| Error::format("Invalid Unicode character reference"))
}

fn split_qname(raw: &str) -> (&str, &str) {
    raw.split_once(':').unwrap_or(("", raw))
}

fn lookup_namespace(prefix: &str, scopes: &[Vec<(String, Option<String>)>]) -> Option<String> {
    for scope in scopes.iter().rev() {
        for (name, value) in scope.iter().rev() {
            if name == prefix {
                return value.clone();
            }
        }
    }
    None
}

fn resolve_element_name(raw: &str, scopes: &[Vec<(String, Option<String>)>]) -> Result<String> {
    let (prefix, local) = split_qname(raw);
    if local.is_empty() {
        return Err(Error::format("Invalid XML element name"));
    }
    if prefix.is_empty() {
        if let Some(uri) = lookup_namespace("", scopes)
            && !uri.is_empty()
        {
            return Ok(format!("{uri}|{local}"));
        }
        return Ok(local.to_owned());
    }
    let Some(uri) = lookup_namespace(prefix, scopes) else {
        return Err(Error::format("Unbound XML namespace prefix"));
    };
    Ok(format!("{uri}|{local}"))
}

fn resolve_attribute_name(raw: &str, scopes: &[Vec<(String, Option<String>)>]) -> Result<String> {
    let (prefix, local) = split_qname(raw);
    if prefix.is_empty() {
        return Ok(local.to_owned());
    }
    if prefix == "xml" {
        return Ok(format!("{XML_NS}{local}"));
    }
    let Some(uri) = lookup_namespace(prefix, scopes) else {
        return Err(Error::format("Unbound XML namespace prefix"));
    };
    Ok(format!("{uri}|{local}"))
}

struct WindowBuilder<'a> {
    index: &'a ChapterIndex,
    document: Document,
    global_nodes: Vec<usize>,
    global_to_local: Vec<usize>,
    retained: Vec<bool>,
    declaration: Vec<bool>,
    selected: Vec<bool>,
    projection: bool,
    first: usize,
    last: usize,
    budget: usize,
    tracker: MemoryTracker,
    stack: Vec<ReplayFrame>,
    ns_scopes: Vec<Vec<(String, Option<String>)>>,
    global: usize,
    pending_text: Option<PendingText>,
    finished: bool,
}

struct ReplayFrame {
    global: usize,
    declaration: bool,
}

struct PendingText {
    local: Option<usize>,
    raw: Option<String>,
}

impl<'a> WindowBuilder<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        index: &'a ChapterIndex,
        metadata: &'a Document,
        first: usize,
        last: usize,
        projection: bool,
        budget: usize,
        mut tracker: MemoryTracker,
    ) -> Result<Self> {
        if first > last || last > index.entry_len() {
            return Err(Error::argument("Invalid chapter window input"));
        }
        let n = index.entry_len();
        tracker.charge(
            n * (std::mem::size_of::<bool>() * 3 + std::mem::size_of::<usize>()),
            "chapter window map",
        )?;
        let selected: Vec<bool> = (0..n).map(|i| i >= first && i < last).collect();
        let mut declaration = vec![false; n];
        for node in 2..n {
            let parent = index.parent(node).unwrap_or(0);
            let name = index.name(node).unwrap_or("");
            let tag = local_name(name);
            declaration[node] = declaration.get(parent).copied().unwrap_or(false)
                || tag == "style"
                || tag == "link";
        }
        let mut retained = vec![false; n];
        retained[0] = true;
        if n > 1 {
            retained[1] = true;
        }
        for node in 2..n {
            if selected[node] || declaration[node] {
                let mut current = Some(node);
                while let Some(id) = current {
                    if id >= n {
                        break;
                    }
                    retained[id] = true;
                    current = index.parent(id);
                }
            }
        }
        let mut document = Document::new_empty(metadata.format);
        document.title.clone_from(&metadata.title);
        document.language.clone_from(&metadata.language);
        document.page_progression = metadata.page_progression;
        document.spread_none = metadata.spread_none;
        document.has_ncx = metadata.has_ncx;
        document.ncx_resource = metadata.ncx_resource;
        document.resources = metadata
            .resources
            .iter()
            .map(|r| Resource {
                id: r.id.clone(),
                path: r.path.clone(),
                media_type: r.media_type.clone(),
                properties: r.properties.clone(),
                data: None,
            })
            .collect();
        if let Some(loader) = metadata.resource_loader() {
            document.set_resource_loader(loader);
        }
        document.push_node(None, None, NodeKind::Document, None, None)?;
        let chapter_meta = metadata.chapters.first();
        document.chapters.push(Chapter {
            id: chapter_meta.map_or_else(String::new, |c| c.id.clone()),
            path: chapter_meta.map_or_else(String::new, |c| c.path.clone()),
            root: 1,
            resource: chapter_meta.and_then(|c| c.resource),
            in_spine: true,
            linear: true,
        });
        document.push_node(Some(0), Some(0), NodeKind::Chapter, None, None)?;
        let mut global_to_local = vec![NO_NODE; n];
        global_to_local[0] = 0;
        global_to_local[1] = 1;
        let mut global_nodes = Vec::new();
        global_nodes
            .try_reserve_exact(2)
            .map_err(|_| Error::new(Status::Memory, "Chapter window map allocation failed"))?;
        global_nodes.push(0);
        global_nodes.push(1);
        tracker.charge(
            global_nodes.capacity() * std::mem::size_of::<usize>(),
            "chapter window map",
        )?;
        Ok(Self {
            index,
            document,
            global_nodes,
            global_to_local,
            retained,
            declaration,
            selected,
            projection,
            first,
            last,
            budget,
            tracker,
            stack: vec![ReplayFrame {
                global: 1,
                declaration: false,
            }],
            ns_scopes: vec![vec![(
                "xml".to_owned(),
                Some("http://www.w3.org/XML/1998/namespace".to_owned()),
            )]],
            global: 2,
            pending_text: None,
            finished: false,
        })
    }

    fn parse_events<R: BufRead>(
        &mut self,
        reader: &mut Reader<io::Take<R>>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let mut buf = Vec::with_capacity(8192);
        let mut event_capacity = 8192;
        let mut skipped = 0;
        let mut events = 0usize;
        loop {
            if events.is_multiple_of(64) {
                check_cancelled(control)?;
            }
            events += 1;
            let before = reader.buffer_position() as usize + skipped;
            buf.clear();
            // quick-xml normally accumulates an entire character-data event.
            // Drain character data ourselves so the token allocation stays
            // bounded even if one element contains 100 MiB of uninterrupted text.
            reader.get_mut().set_limit(8192);
            if read_text_chunk(reader.get_mut(), &mut buf)? {
                skipped += buf.len();
                let s = std::str::from_utf8(&buf)
                    .map_err(|_| Error::encoding("Invalid UTF-8 chapter text"))?;
                let normalized;
                let text = if s.contains('\r') {
                    normalized = s.replace("\r\n", "\n").replace('\r', "\n");
                    normalized.as_str()
                } else {
                    s
                };
                self.text(text, before, before + buf.len())?;
                continue;
            }
            let limit = self
                .tracker
                .budget
                .saturating_sub(self.tracker.live)
                .clamp(8192, 1024 * 1024);
            reader.get_mut().set_limit(limit as u64);
            let event = reader.read_event_into(&mut buf);
            if reader.get_ref().limit() == 0 {
                return Err(Error::limit("XML markup exceeds chapter workspace"));
            }
            let event = event.map_err(|err| map_xml_error(err, "Chapter XML is invalid"))?;
            let after = reader.buffer_position() as usize + skipped;
            let is_eof = matches!(&event, Event::Eof);
            match event {
                Event::Start(start) => self.start_element(&start, before, after, false)?,
                Event::Empty(start) => self.start_element(&start, before, after, true)?,
                Event::End(_) => self.end_element(after)?,
                Event::Text(text) => {
                    let decoded = text.xml10_content().map_err(|err| {
                        Error::encoding(format!("Invalid chapter XML text: {err}"))
                    })?;
                    self.text(&decoded, before, after)?;
                }
                Event::CData(data) => {
                    let decoded = data
                        .decode()
                        .map_err(|err| Error::encoding(format!("Invalid CDATA text: {err}")))?;
                    self.text(&decoded, before, after)?;
                }
                Event::GeneralRef(reference) => {
                    let decoded = decode_reference(&reference)?;
                    let mut encoded = [0u8; 4];
                    self.text(decoded.encode_utf8(&mut encoded), before, after)?;
                }
                Event::DocType(doctype) => {
                    let raw = doctype
                        .decode()
                        .map_err(|_| Error::format("Invalid DOCTYPE declaration"))?;
                    if raw.to_ascii_uppercase().contains("ENTITY") {
                        return Err(Error::format("Chapter entity declarations are unsupported"));
                    }
                }
                Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::Eof => {}
            }
            if buf.capacity() > event_capacity {
                self.tracker
                    .charge(buf.capacity() - event_capacity, "XML token")?;
                event_capacity = buf.capacity();
            }
            if is_eof {
                break;
            }
        }
        Ok(())
    }

    fn start_element(
        &mut self,
        start: &BytesStart<'_>,
        before: usize,
        after: usize,
        empty: bool,
    ) -> Result<()> {
        self.flush_pending_text();
        if self.stack.len() > MAX_TREE_DEPTH {
            return Err(Error::limit("Chapter window depth exceeds limit"));
        }
        let qname = start.name();
        let raw_name = std::str::from_utf8(qname.as_ref())
            .map_err(|_| Error::encoding("Chapter XML name is not UTF-8"))?;
        let mut raw_attrs = Vec::new();
        for attr in start.attributes() {
            let attr =
                attr.map_err(|err| Error::format(format!("Invalid XML attribute: {err}")))?;
            let key = std::str::from_utf8(attr.key.as_ref())
                .map_err(|_| Error::encoding("XML attribute name is not UTF-8"))?
                .to_owned();
            let value = attr
                .unescape_value()
                .map_err(|err| Error::format(format!("Invalid XML attribute value: {err}")))?
                .into_owned();
            if raw_attrs.len() >= MAX_NODE_ATTRIBUTES * 2 {
                return Err(Error::limit(
                    "Chapter namespace or attribute limit exceeded",
                ));
            }
            raw_attrs.push((key, value));
        }
        let mut declarations = Vec::new();
        for (key, value) in &raw_attrs {
            if key == "xmlns" {
                declarations.push((String::new(), Some(value.clone())));
            } else if let Some(prefix) = key.strip_prefix("xmlns:") {
                if prefix.is_empty() {
                    return Err(Error::format("Invalid namespace declaration"));
                }
                declarations.push((
                    prefix.to_owned(),
                    (!value.is_empty()).then(|| value.clone()),
                ));
            }
        }
        self.ns_scopes.push(declarations);
        let expanded = resolve_element_name(raw_name, &self.ns_scopes)?;
        let local = local_name(&expanded).to_owned();
        let mut attrs = Vec::new();
        for (key, value) in raw_attrs {
            if key == "xmlns" || key.starts_with("xmlns:") {
                continue;
            }
            attrs.push(Attribute {
                name: resolve_attribute_name(&key, &self.ns_scopes)?,
                value,
            });
        }
        if attrs.len() > MAX_NODE_ATTRIBUTES {
            return Err(Error::limit("Chapter attribute count exceeds limit"));
        }
        let mut kind = NodeKind::from_xml_name(&expanded);
        let epub_type = format!("{EPUB_NS}type");
        for attr in &attrs {
            if (attr.name == epub_type
                && (has_token(Some(&attr.value), "footnote")
                    || has_token(Some(&attr.value), "endnote")))
                || (attr.name == "role"
                    && (has_token(Some(&attr.value), "doc-footnote")
                        || has_token(Some(&attr.value), "doc-endnote")))
            {
                kind = NodeKind::Note;
            }
        }
        let global = self.global;
        if global >= self.index.entry_len() {
            return Err(Error::format("Chapter replay has extra nodes"));
        }
        let parent_global = self.stack.last().map_or(1, |f| f.global);
        let expected = &self.index.entries[global];
        if expected.kind != kind
            || expected.parent.get() != Some(parent_global)
            || self.index.name(global) != Some(expanded.as_str())
            || (self.retained[global] && expected.attributes.as_ref() != attrs.as_slice())
        {
            return Err(Error::format("Chapter replay differs from index"));
        }
        let declaration = self.stack.last().is_some_and(|parent| parent.declaration)
            || local == "style"
            || local == "link";
        if declaration != self.declaration[global] {
            return Err(Error::format(
                "Chapter replay declaration differs from index",
            ));
        }
        self.global += 1;
        if self.retained[global] {
            let local_parent = self
                .global_to_local
                .get(parent_global)
                .copied()
                .filter(|&p| p != NO_NODE)
                .ok_or_else(|| Error::format("Chapter window ancestor is missing"))?;
            let local_idx = self.document.push_node(
                Some(local_parent),
                Some(0),
                kind,
                Some(expanded.clone()),
                None,
            )?;
            self.document.nodes[local_idx].attributes.clone_from(&attrs);
            self.global_to_local[global] = local_idx;
            self.push_global(local_idx, global)?;
            let mut bytes =
                std::mem::size_of::<exreader_core::document::DocNode>() + expanded.len() + 1;
            for attr in &attrs {
                bytes += std::mem::size_of::<Attribute>() + attr.name.len() + attr.value.len() + 2;
            }
            self.tracker.charge(bytes, "chapter window node")?;
        }
        self.stack.push(ReplayFrame {
            global,
            declaration,
        });
        let _ = (before, after);
        if empty {
            self.end_element(after)?;
        }
        Ok(())
    }

    fn end_element(&mut self, after: usize) -> Result<()> {
        self.flush_pending_text();
        if self.stack.len() <= 1 {
            return Err(Error::format("Unexpected chapter closing element"));
        }
        self.stack.pop();
        if self.ns_scopes.len() > 1 {
            self.ns_scopes.pop();
        }
        let _ = after;
        Ok(())
    }

    fn text(&mut self, decoded: &str, before: usize, after: usize) -> Result<()> {
        if decoded.is_empty()
            || (self.stack.len() == 1 && decoded.trim_start_matches('\u{feff}').trim().is_empty())
        {
            return Ok(());
        }
        if self.pending_text.is_none() {
            let global = self.global;
            if global >= self.index.entry_len() {
                return Err(Error::format("Chapter replay has extra text nodes"));
            }
            let parent_global = self.stack.last().map_or(1, |f| f.global);
            let expected = &self.index.entries[global];
            if expected.kind != NodeKind::Text || expected.parent.get() != Some(parent_global) {
                return Err(Error::format("Chapter replay differs from index"));
            }
            self.global += 1;
            let local = if self.retained[global] {
                let local_parent = self
                    .global_to_local
                    .get(parent_global)
                    .copied()
                    .filter(|&p| p != NO_NODE)
                    .ok_or_else(|| Error::format("Chapter window ancestor is missing"))?;
                let idx = self.document.push_node(
                    Some(local_parent),
                    Some(0),
                    NodeKind::Text,
                    None,
                    None,
                )?;
                self.global_to_local[global] = idx;
                self.push_global(idx, global)?;
                self.tracker.charge(
                    std::mem::size_of::<exreader_core::document::DocNode>(),
                    "chapter window node",
                )?;
                Some(idx)
            } else {
                None
            };
            let want_raw = (self.projection && self.selected[global]) || self.declaration[global];
            self.pending_text = Some(PendingText {
                local,
                raw: want_raw.then(String::new),
            });
        }
        let pending = self.pending_text.as_mut().unwrap();
        if let Some(raw) = pending.raw.as_mut() {
            let needed = raw.len() + decoded.len();
            if needed > raw.capacity() {
                let next = needed.max(raw.capacity() * 2);
                self.tracker
                    .replace(raw.capacity(), next, "chapter window text")?;
                raw.try_reserve_exact(next - raw.len())
                    .map_err(|_| Error::new(Status::Memory, "Chapter text allocation failed"))?;
            }
            raw.push_str(decoded);
        }
        let _ = (before, after);
        Ok(())
    }

    fn flush_pending_text(&mut self) {
        if let Some(pending) = self.pending_text.take()
            && let Some(local) = pending.local
        {
            self.document.nodes[local].text = pending.raw;
        }
    }

    fn push_global(&mut self, local: usize, global: usize) -> Result<()> {
        if self.global_nodes.len() == self.global_nodes.capacity() {
            let next_cap = if self.global_nodes.capacity() == 0 {
                16
            } else {
                self.global_nodes.capacity() * 2
            };
            let old_bytes = self.global_nodes.capacity() * std::mem::size_of::<usize>();
            let new_bytes = next_cap * std::mem::size_of::<usize>();
            self.tracker
                .replace(old_bytes, new_bytes, "chapter window map")?;
            self.global_nodes
                .try_reserve_exact(next_cap - self.global_nodes.len())
                .map_err(|_| Error::new(Status::Memory, "Chapter window map allocation failed"))?;
        }
        self.global_nodes.push(global);
        if self.global_to_local.get(global) != Some(&local) {
            return Err(Error::format("Invalid chapter window mapping"));
        }
        Ok(())
    }

    fn finish(mut self, control: Option<&Control<'_>>) -> Result<ChapterWindow> {
        check_cancelled(control)?;
        self.flush_pending_text();
        if self.stack.len() != 1 || self.global != self.index.entry_len() {
            return Err(Error::format("Chapter replay is incomplete"));
        }
        self.finished = true;
        let mut text_base = 0usize;
        if self.projection {
            let raw_bytes: usize = self
                .document
                .nodes
                .iter()
                .filter_map(|n| n.text.as_ref().map(String::len))
                .sum();
            let preflight = self
                .tracker
                .live
                .saturating_add(raw_bytes.saturating_mul(2))
                .saturating_add(
                    self.document.nodes.len()
                        * std::mem::size_of::<exreader_core::document::TextBlock>(),
                );
            if preflight > self.budget {
                return Err(Error::limit("Chapter projection exceeds window budget"));
            }
            self.document.finish_projection()?;
            let mut base: Option<usize> = None;
            for global in self.first..self.last {
                let Some(entry) = self.index.entries.get(global) else {
                    continue;
                };
                if entry.kind != NodeKind::Text {
                    continue;
                }
                let (Some(gs), Some(ge)) = (entry.start.get(), entry.end.get()) else {
                    continue;
                };
                let Some(local) = self.global_to_local.get(global).copied() else {
                    continue;
                };
                if local == NO_NODE {
                    continue;
                }
                let lnode = &self.document.nodes[local];
                let (Some(ls), Some(le)) = (lnode.start, lnode.end) else {
                    return Err(Error::format(
                        "Chapter window projection differs from index",
                    ));
                };
                if ls < le {
                    let candidate = gs.checked_sub(ls).ok_or_else(|| {
                        Error::format("Chapter window projection differs from index")
                    })?;
                    if let Some(existing) = base {
                        if existing != candidate {
                            return Err(Error::format(
                                "Chapter window projection differs from index",
                            ));
                        }
                    } else {
                        base = Some(candidate);
                    }
                }
                if le > ge {
                    return Err(Error::format(
                        "Chapter window projection differs from index",
                    ));
                }
            }
            let mut base = base.unwrap_or(0);
            if base == 1 {
                let needed = (self.first..self.last).any(|global| {
                    let Some(entry) = self.index.entries.get(global) else {
                        return false;
                    };
                    if entry.kind != NodeKind::Text
                        || entry.start.get() != Some(0)
                        || entry.end.get() != Some(0)
                    {
                        return false;
                    }
                    let Some(local) = self.global_to_local.get(global).copied() else {
                        return false;
                    };
                    local != NO_NODE
                        && self.document.nodes[local].start == Some(0)
                        && self.document.nodes[local].end == Some(0)
                });
                if needed {
                    self.document.text.insert(0, '\n');
                    for (i, node) in self.document.nodes.iter_mut().enumerate() {
                        if i == 0 {
                            if let Some(end) = node.end.as_mut() {
                                *end += 1;
                            }
                        } else if node.start.is_some() || node.end.is_some() {
                            if let Some(start) = node.start.as_mut() {
                                *start += 1;
                            }
                            if let Some(end) = node.end.as_mut() {
                                *end += 1;
                            }
                        }
                    }
                    for block in &mut self.document.blocks {
                        block.start += 1;
                        block.end += 1;
                    }
                    base = 0;
                }
            }
            text_base = base;
            for global in self.first..self.last {
                let Some(entry) = self.index.entries.get(global) else {
                    continue;
                };
                let (Some(gs), Some(ge)) = (entry.start.get(), entry.end.get()) else {
                    continue;
                };
                let Some(local) = self.global_to_local.get(global).copied() else {
                    continue;
                };
                if local == NO_NODE {
                    continue;
                }
                let lnode = &self.document.nodes[local];
                if lnode.start.map(|s| s + base) != Some(gs)
                    || lnode.end.map(|e| e + base) != Some(ge)
                {
                    return Err(Error::format(
                        "Chapter window projection differs from index",
                    ));
                }
            }
        }
        if self.document.nodes.len() != self.global_nodes.len() {
            return Err(Error::format("Chapter window node map is inconsistent"));
        }
        let mut memory_bytes = self.document.memory_size();
        memory_bytes += self.global_nodes.capacity() * std::mem::size_of::<usize>();
        if memory_bytes > self.budget {
            return Err(Error::limit("Chapter window exceeds budget"));
        }
        let peak_bytes = self
            .tracker
            .peak
            .max(memory_bytes.saturating_add(SOURCE_READ_BUFFER));
        if peak_bytes > self.budget {
            return Err(Error::limit("Chapter window exceeds workspace"));
        }

        Ok(ChapterWindow {
            document: self.document,
            global_nodes: self.global_nodes,
            text_base,
            memory_bytes,
            peak_bytes,
            first: self.first,
            last: self.last,
        })
    }
}
