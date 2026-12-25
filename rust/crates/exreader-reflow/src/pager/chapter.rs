// SPDX-License-Identifier: MIT

//! Bounded publication traversal. Structural IDs live in the XML index, while
//! replay windows own the only copy of the current segment of the XHTML body.

mod routes;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use super::{ChapterOptions, ChapterStats};
use crate::css::{ComputedStyle, CssDisplay, StyleSheet};
use crate::layout::{
    FlowBuilder, FlowSource, LayoutConfig, decode_document_images, resolve_effective_font,
};
use crate::text::{FontSet, WritingMode};
use exreader_core::anchor::Anchor;
use exreader_core::cfi::CfiPoint;
use exreader_core::document::{Document, NodeKind};
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::fixed::{AnchorMatch, AnchorState};
use exreader_formats::EpubIndex;
use exreader_formats::chapter::{ChapterIndex, ChapterTextReader, visit_text};
use exreader_formats::txt::resolve_stream_anchor;

// Allow for the ZIP decoder's DEFLATE state, read buffers and stream wrapper.
// The caller's compressed book, decoded image surfaces and fonts are shared.
const ZIP_WORKSPACE: usize = 128 * 1024;

pub(super) struct ChapterReader {
    epub: Arc<EpubIndex>,
    part: usize,
    index: ChapterIndex,
    metadata: Document,
    reader: RefCell<ChapterTextReader>,
    budget: usize,
    stats: Cell<ChapterStats>,
    querying: Cell<bool>,
    continuation: Cell<usize>,
}

struct Reset<'a>(&'a Cell<bool>);
impl Drop for Reset<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl ChapterReader {
    pub(super) fn open(
        epub: Arc<EpubIndex>,
        part: usize,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        options: ChapterOptions,
        control: Option<&Control<'_>>,
    ) -> Result<(Rc<Self>, FlowBuilder<'static>)> {
        let metadata = epub.part_metadata(part)?;
        let css_bytes = config.user_css.as_deref().map_or(0, str::len);
        if css_bytes > 1024 * 1024 {
            return Err(Error::limit("Chapter user CSS exceeds 1 MiB"));
        }
        let base = ZIP_WORKSPACE + metadata.memory_size() + css_bytes;
        let budget = options
            .workspace_budget
            .checked_sub(base)
            .ok_or_else(|| Error::limit("Insufficient chapter workspace"))?;
        let index = {
            let mut source = epub.bounded_source(part, control)?;
            ChapterIndex::parse(source.as_mut(), budget, control)?
        };
        let count = index.node_count();
        let mut peak = base + index.peak_bytes();
        let reserved = base + index.memory_bytes() + count * std::mem::size_of::<u32>();
        let remaining = options
            .workspace_budget
            .checked_sub(reserved)
            .ok_or_else(|| Error::limit("Chapter style map exceeds workspace"))?;
        let mut map = Vec::with_capacity(count);
        let mut palette = StyleSheet {
            styles: Vec::new(),
            font_rules: Vec::new(),
        };
        let mut mode = WritingMode::HorizontalTb;
        let mut images = Vec::new();
        // The current selector engine uses descendant and child combinators.
        // A batch only needs ancestors, plus all declarations (even late CSS).
        for first in (0..count).step_by(2048) {
            let last = (first + 2048).min(count);
            let view = index.style_window(&metadata, first, last, remaining, control)?;
            let minimum = view.document.nodes.len() * std::mem::size_of::<ComputedStyle>();
            if view.peak_bytes + minimum + palette.memory_size() > remaining {
                return Err(Error::limit("Chapter CSS working set exceeds budget"));
            }
            let mut css = crate::css::CssWorkspace::new(
                remaining - view.peak_bytes - minimum - palette.memory_size(),
            );
            let styles = StyleSheet::compute_limited(
                &view.document,
                config.page.font_size,
                config.page.line_height,
                config.page.paragraph_spacing,
                config.direction,
                config.document_css,
                config.user_css.as_deref(),
                control,
                &mut css,
            )?;
            if first == 0 {
                palette.font_rules.clone_from(&styles.font_rules);
            }
            for (local, &global) in view.global_nodes.iter().enumerate() {
                if !(first..last).contains(&global) {
                    continue;
                }
                let style = styles.get(local);
                if !mode.is_vertical()
                    && style.display != CssDisplay::None
                    && index.kind(global) != Some(NodeKind::Text)
                    && style.writing_mode.is_vertical()
                {
                    mode = style.writing_mode;
                }
                let style_id = palette
                    .styles
                    .iter()
                    .rposition(|st| st == style)
                    .unwrap_or_else(|| {
                        palette.styles.push(style.clone());
                        palette.styles.len() - 1
                    });
                map.push(style_id as u32);
            }
            let workspace = reserved
                + view.peak_bytes
                + palette.memory_size()
                + styles.memory_size()
                + css.peak;
            peak = peak.max(workspace);
            if peak > options.workspace_budget {
                return Err(Error::limit("Chapter CSS exceeds workspace"));
            }
            let batch =
                decode_document_images(&view.document, config.decode_image.as_ref(), control)?;
            if let Some(batch) = Arc::into_inner(batch) {
                for image in batch {
                    if !images.iter().any(|(id, _)| *id == image.0) {
                        images.push(image);
                    }
                }
            }
        }
        if map.len() != count {
            return Err(Error::format("Incomplete style index"));
        }
        let font = resolve_effective_font(&metadata, font, &palette, config.embedded_fonts)?;
        let index_bytes = index.memory_bytes()
            + map.capacity() * std::mem::size_of::<u32>()
            + palette.memory_size();
        let text_budget = options
            .workspace_budget
            .checked_sub(base + index_bytes)
            .ok_or_else(|| Error::limit("Chapter index exceeds workspace"))?;
        let reader = ChapterTextReader::new(options.window_bytes, text_budget)?;
        let stats = ChapterStats {
            book_bytes: epub.archive_size() as usize,
            index_bytes,
            node_count: count,
            projection_bytes: index.text_size(),
            parse_workspace_bytes: base,
            peak_parse_workspace_bytes: peak,
            ..ChapterStats::default()
        };
        let chapter = Rc::new(Self {
            epub,
            part,
            index,
            metadata,
            reader: RefCell::new(reader),
            budget: text_budget,
            stats: Cell::new(stats),
            querying: Cell::new(false),
            continuation: Cell::new(0),
        });
        let source = ChapterFlow {
            chapter: Rc::clone(&chapter),
            palette,
            map,
            error: RefCell::new(None),
        };
        let flow = FlowBuilder::from_stream_source(
            Box::new(source),
            font,
            config.clone(),
            Arc::new(images),
            mode,
        );
        Ok((chapter, flow))
    }

    pub(super) fn stats(&self) -> ChapterStats {
        let mut stats = self.stats.get();
        let memory = self.reader.borrow().stats();
        stats.windows_loaded = memory.loaded;
        stats.windows_evicted = memory.evicted;
        stats.peak_parse_workspace_bytes = stats
            .peak_parse_workspace_bytes
            .max(stats.index_bytes + stats.parse_workspace_bytes + memory.peak);
        stats.parse_workspace_bytes += memory.retained + self.continuation.get();
        stats
    }

    fn text(&self, node: usize, projection: bool, control: Option<&Control<'_>>) -> Result<String> {
        self.reader
            .try_borrow_mut()
            .map_err(|_| Error::argument("Reentrant chapter text request"))?
            .text(
                &self.index,
                node,
                projection,
                || self.epub.bounded_source(self.part, control),
                control,
            )
    }

    pub(super) fn read(
        &self,
        start: usize,
        end: usize,
        sink: impl FnMut(&str) -> Result<()>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if self.querying.replace(true) {
            return Err(Error::argument("Reentrant chapter query"));
        }
        let _reset = Reset(&self.querying);
        visit_text(
            &self.index,
            start,
            end,
            |n| self.text(n, true, control),
            sink,
            control,
        )
    }

    pub(super) fn anchor_create(
        &self,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Anchor> {
        if start > end || end > self.index.text_size() {
            return Err(Error::argument("Invalid quote range"));
        }
        if end - start > Limits::ANCHOR_QUOTE_LIMIT {
            return Err(Error::limit("Quote exceeds 64 KiB"));
        }
        let mut exact = String::with_capacity(end - start);
        self.read(
            start,
            end,
            |s| {
                exact.push_str(s);
                Ok(())
            },
            control,
        )?;
        let mut prefix = String::new();
        let mut suffix = String::new();
        // Read only the text nodes adjacent to the selection. First expand
        // to whole node boundaries to avoid cutting through a UTF-8 scalar.
        let left = start.saturating_sub(4 * Limits::ANCHOR_CONTEXT_SCALARS);
        let right = (end + 4 * Limits::ANCHOR_CONTEXT_SCALARS).min(self.index.text_size());
        let lo = self
            .index
            .text_node_at(left)
            .and_then(|i| self.index.projected_range(i))
            .map_or(left, |x| x.0);
        let hi = self
            .index
            .text_node_at(right)
            .and_then(|i| self.index.projected_range(i))
            .map_or(right, |x| x.1);
        self.read(
            lo,
            start,
            |s| {
                prefix.push_str(s);
                if let Some((n, _)) = prefix
                    .char_indices()
                    .rev()
                    .nth(Limits::ANCHOR_CONTEXT_SCALARS - 1)
                {
                    prefix.drain(..n);
                }
                Ok(())
            },
            control,
        )?;
        self.read(
            end,
            hi,
            |s| {
                let rem = Limits::ANCHOR_CONTEXT_SCALARS.saturating_sub(suffix.chars().count());
                suffix.extend(s.chars().take(rem));
                Ok(())
            },
            control,
        )?;
        Ok(Anchor {
            start: Some(start),
            end: Some(end),
            exact: Some(exact),
            prefix: Some(prefix),
            suffix: Some(suffix),
            chapter: Some(self.metadata.chapters[0].path.clone()),
        })
    }

    pub(super) fn anchor_resolve(
        &self,
        anchor: &Anchor,
        control: Option<&Control<'_>>,
    ) -> Result<AnchorMatch> {
        check_cancelled(control)?;
        anchor.validate()?;
        if anchor
            .chapter
            .as_ref()
            .is_some_and(|s| !s.is_empty() && *s != self.metadata.chapters[0].path)
        {
            return Ok(AnchorMatch {
                state: AnchorState::Missing,
                range: None,
            });
        }
        resolve_stream_anchor(
            anchor,
            |sink| self.read(0, self.index.text_size(), sink, control),
            control,
        )
    }

    fn cfi_view(
        &self,
        point: Option<CfiPoint>,
        path: Option<&str>,
        control: Option<&Control<'_>>,
    ) -> Result<Document> {
        check_cancelled(control)?;
        if self.querying.get() {
            return Err(Error::argument("Reentrant chapter query"));
        }
        let live = self.reader.borrow().stats().retained + self.continuation.get();
        let budget = self
            .budget
            .checked_sub(live)
            .ok_or_else(|| Error::limit("CFI exceeds workspace"))?;
        let view =
            self.index
                .style_window(&self.metadata, 0, self.index.node_count(), budget, control)?;
        let mut doc = view.document;
        let node = if let Some(pt) = point {
            pt.node
        } else {
            let path = path.unwrap_or_default();
            let prefix = routes::body_path(path);
            doc.cfi_path_resolve(0, prefix, control)?.node
        };
        if node >= self.index.node_count() {
            return Err(Error::argument("Invalid CFI point"));
        }
        let mut peak = view.peak_bytes + self.continuation.get();
        let mut loaded = 0usize;
        // Preserve every element ordinal, but populate only enough adjacent raw
        // text for the 32-scalar assertion on either side of the target.
        for backwards in [true, false] {
            let mut scalars = 0usize;
            let mut space = false;
            let mut at = node;
            loop {
                if self.index.kind(at) == Some(NodeKind::Text) && (at != node || backwards) {
                    let (a, b) = self.index.source_range(at).unwrap();
                    if view.peak_bytes + 3 * (loaded + b - a) > budget {
                        return Err(Error::limit("CFI text exceeds workspace"));
                    }
                    let text = self.text(at, false, control)?;
                    loaded += text.capacity();
                    if at != node {
                        for ch in text.chars() {
                            if !ch.is_ascii_whitespace() || !space {
                                scalars += 1;
                            }
                            space = ch.is_ascii_whitespace();
                        }
                    }
                    doc.nodes[at].text = Some(text);
                    peak = peak.max(
                        view.peak_bytes
                            + 3 * loaded
                            + self.reader.borrow().stats().retained
                            + self.continuation.get(),
                    );
                    if peak > self.budget {
                        return Err(Error::limit("CFI view exceeds workspace"));
                    }
                    if scalars >= 33 {
                        break;
                    }
                }
                if backwards {
                    if at == 0 {
                        break;
                    }
                    at -= 1;
                } else {
                    at += 1;
                    if at >= self.index.node_count() {
                        break;
                    }
                }
            }
        }
        let mut stats = self.stats.get();
        stats.peak_parse_workspace_bytes = stats
            .peak_parse_workspace_bytes
            .max(stats.index_bytes + stats.parse_workspace_bytes + peak);
        self.stats.set(stats);
        Ok(doc)
    }

    pub(super) fn cfi_create(
        &self,
        point: CfiPoint,
        context: usize,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        check_cancelled(control)?;
        if self.index.kind(point.node) == Some(NodeKind::Text) {
            return self.text_cfi(point, context, control);
        }
        let doc = self.cfi_view(Some(point), None, control)?;
        full_cfi(&self.epub, self.part, &doc, point, context, control)
    }
    pub(super) fn cfi_resolve(&self, cfi: &str, control: Option<&Control<'_>>) -> Result<CfiPoint> {
        let prefix = self.epub.cfi_prefix(self.part, control)?;
        let path = cfi
            .strip_prefix(&prefix)
            .and_then(|p| p.strip_suffix(')'))
            .ok_or_else(|| Error::argument("CFI points to another spine part"))?;
        if let Some(point) = self.resolve_text_cfi(path, control)? {
            return Ok(point);
        }
        self.cfi_view(None, Some(path), control)?
            .cfi_path_resolve(0, path, control)
    }
}

pub(super) fn full_cfi(
    epub: &EpubIndex,
    part: usize,
    doc: &Document,
    point: CfiPoint,
    context: usize,
    control: Option<&Control<'_>>,
) -> Result<String> {
    let chapter = epub
        .document()
        .chapters
        .get(part)
        .ok_or_else(|| Error::argument("Unknown part"))?;
    if doc.chapters.len() != 1 || doc.chapters[0].path != chapter.path {
        return Err(Error::argument("Snapshot belongs to another part"));
    }
    let route = epub.cfi_prefix(part, control)?;
    let path = if context == 0 {
        doc.cfi_path_create(0, point, control)?
    } else {
        doc.cfi_path_create_quoted(0, point, context, control)?
    };
    Ok(format!("{route}{path})"))
}

struct ChapterFlow {
    chapter: Rc<ChapterReader>,
    palette: StyleSheet,
    map: Vec<u32>,
    error: RefCell<Option<Error>>,
}

impl ChapterFlow {
    fn fetch(&self, node: usize, projected: bool, control: Option<&Control<'_>>) -> Option<String> {
        match self.chapter.text(node, projected, control) {
            Ok(s) => Some(s),
            Err(error) => {
                self.error.borrow_mut().get_or_insert(error);
                None
            }
        }
    }
}
impl FlowSource for ChapterFlow {
    fn node_count(&self) -> usize {
        self.chapter.index.node_count()
    }
    fn text_len(&self) -> usize {
        self.chapter.index.text_size()
    }
    fn kind(&self, node: usize) -> NodeKind {
        self.chapter.index.kind(node).unwrap()
    }
    fn parent(&self, node: usize) -> Option<usize> {
        self.chapter.index.parent(node)
    }
    fn first_child(&self, node: usize) -> Option<usize> {
        self.chapter.index.first_child(node)
    }
    fn next_sibling(&self, node: usize) -> Option<usize> {
        self.chapter.index.next_sibling(node)
    }
    fn chapter_of(&self, node: usize) -> Option<usize> {
        (node > 0).then_some(0)
    }
    fn start(&self, node: usize) -> Option<usize> {
        self.chapter.index.projected_range(node).map(|x| x.0)
    }
    fn end(&self, node: usize) -> Option<usize> {
        self.chapter.index.projected_range(node).map(|x| x.1)
    }
    fn name(&self, node: usize) -> Option<String> {
        self.chapter.index.name(node).map(str::to_owned)
    }
    fn attr(&self, node: usize, name: &str) -> Option<String> {
        self.chapter.index.attribute(node, name).map(str::to_owned)
    }
    fn raw_text(&self, node: usize) -> Option<String> {
        if self.kind(node) == NodeKind::Text {
            self.fetch(node, false, None)
        } else {
            None
        }
    }
    fn text_slice_controlled(
        &self,
        node: usize,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> String {
        let Some(text) = self.fetch(node, true, control) else {
            return String::new();
        };
        let Some(base) = self.start(node) else {
            return String::new();
        };
        if start == base && end == base + text.len() {
            return text;
        }
        text.get(start - base..text.floor_char_boundary(end - base))
            .unwrap_or_default()
            .to_owned()
    }
    fn style(&self, node: usize) -> &ComputedStyle {
        self.palette.get(self.map[node] as usize)
    }
    fn spine_chapters(&self) -> Vec<(usize, usize)> {
        vec![(0, 1)]
    }
    fn chapter_path(&self, chapter: usize) -> Option<String> {
        self.chapter
            .metadata
            .chapters
            .get(chapter)
            .map(|c| c.path.clone())
    }
    fn resource_by_path(&self, path: &str) -> Option<usize> {
        self.chapter
            .metadata
            .resources
            .iter()
            .position(|r| r.path == path)
    }
    fn check_workspace(&self, live: usize, scratch: usize) -> Result<()> {
        let r = &self.chapter;
        let available = r
            .budget
            .checked_sub(live + scratch)
            .ok_or_else(|| Error::limit("Layout continuation exceeds chapter workspace"))?;
        let mut reader = r.reader.borrow_mut();
        reader.set_workspace(available)?;
        let mut stats = r.stats.get();
        let observed = stats.index_bytes
            + stats.parse_workspace_bytes
            + live
            + scratch
            + reader.stats().retained;
        stats.peak_parse_workspace_bytes = stats.peak_parse_workspace_bytes.max(observed);
        r.stats.set(stats);
        r.continuation.set(live);
        Ok(())
    }
    fn take_error(&self) -> Option<Error> {
        self.error.borrow_mut().take()
    }
}
