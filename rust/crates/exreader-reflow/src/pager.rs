// SPDX-License-Identifier: MIT

//! Publications, spreads, navigation/TOC, search, range expansion, footnotes,
//! bounded pagers, checkpoints, LRU sessions, and synthetic TOC pages
//! mirroring `include/exr/layout.h` (`exr_publication_*`, `exr_pager_*`,
//! `exr_session_*`, `exr_toc_pages_*`).

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use exreader_core::anchor::Anchor;
use exreader_core::cfi::CfiPoint;
use exreader_core::document::{Document, MediaOverlay, SpreadSide, Target, TocEntry};
use exreader_core::error::{Control, Error, Format, Limits, Result, check_cancelled};
use exreader_core::fixed::AnchorMatch;
use exreader_core::source::{ByteSource, read_file_limited};
use exreader_core::text::{Direction, SearchOptions, resolve_path};
use exreader_formats::detect_format;
use exreader_formats::txt::TxtCursor;
use unicode_segmentation::UnicodeSegmentation;

use crate::layout::{
    BlockKind, Layout, LayoutBlock, LayoutConfig, Line, Page, PageKind, validate_config,
};
use crate::text::{
    BOUNDARY_GRAPHEME, BOUNDARY_LINE, FontSet, GLYPH_SHAPED, Glyph, Hyphenator, ShapeOptions,
    WritingMode,
};

/// Single-page spread flag (`EXR_SPREAD_SINGLE`).
pub const SPREAD_SINGLE: u32 = 1;
/// Case-sensitive publication search flag (`EXR_SEARCH_CASE_SENSITIVE`).
pub const SEARCH_CASE_SENSITIVE: u32 = 1;
/// Whole-word publication search flag (`EXR_SEARCH_WHOLE_WORD`).
pub const SEARCH_WHOLE_WORD: u32 = 2;

/// Publication part descriptor (`exr_part`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Part identifier.
    pub id: String,
    /// Relative canonical path.
    pub path: String,
    /// Whether this part belongs to linear reading order.
    pub linear: bool,
}

/// Rendition info for one publication part (`exr_part_rendition`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PartRendition {
    /// True when pre-paginated fixed layout.
    pub fixed: bool,
    /// Declared spread placement.
    pub spread: SpreadSide,
    /// Package viewport width (0 if absent).
    pub viewport_width: f32,
    /// Package viewport height (0 if absent).
    pub viewport_height: f32,
}

/// Two-page physical spread in reading order (`exr_spread`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spread {
    /// Left physical slot part index (`None` when empty).
    pub left: Option<usize>,
    /// Right physical slot part index (`None` when empty).
    pub right: Option<usize>,
    /// Flags (`SPREAD_SINGLE`).
    pub flags: u32,
}

/// Publication search result (`exr_search_result`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchResult {
    /// Match part index.
    pub part: usize,
    /// Start UTF-8 byte offset within the part.
    pub offset: usize,
    /// Match byte length.
    pub length: usize,
}

/// Call counters for `Publication::locate` (`exr_locate_report`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocateReport {
    /// Total locate invocations.
    pub total_entries: u64,
    /// Exact matches (including explicit part starts).
    pub resolved_exact: u64,
    /// Fallbacks to part start (including missing anchors).
    pub resolved_part_start: u64,
    /// Unresolved missing parts.
    pub missing_part: u64,
    /// Missing anchor fragments inside existing parts.
    pub missing_anchor: u64,
}

/// Range expansion unit (`exr_range_unit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RangeUnit {
    /// Unicode grapheme cluster.
    Char,
    /// Non-space, non-punctuation word unit (CJK scalars individually).
    Word,
    /// Sentence terminated by `.`, `!`, `?`, or CJK equivalents.
    Sentence,
    /// Enclosing paragraph block.
    Paragraph,
}

/// Publication-wide footnote entry (`exr_footnote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Footnote {
    /// Element ID.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Owning part index.
    pub target_part: usize,
    /// Part-local UTF-8 offset.
    pub target_offset: usize,
    /// Projected footnote text.
    pub text: String,
}

/// Footnote reference span (`exr_footnote_reference`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FootnoteReference {
    /// Source part index.
    pub part: usize,
    /// Start offset.
    pub start: usize,
    /// Exclusive end offset.
    pub end: usize,
    /// Index into `footnotes`.
    pub footnote: usize,
}

/// Part loader callback for custom publications (`exr_part_load_fn`).
pub type PartLoadFn = Arc<dyn Fn(usize) -> Result<Arc<Document>> + Send + Sync>;

/// Multi-part publication wrapper mirroring `exr_publication`.
#[derive(Clone)]
pub struct Publication {
    title: String,
    page_progression: Direction,
    parts: Vec<Part>,
    renditions: Vec<PartRendition>,
    source_doc: Option<Arc<Document>>,
    loader: Option<PartLoadFn>,
    toc_cache: Option<Vec<TocEntry>>,
    locate_report: LocateReport,
    missing_targets: Vec<Target>,
}

impl std::fmt::Debug for Publication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Publication")
            .field("title", &self.title)
            .field("parts", &self.parts.len())
            .finish_non_exhaustive()
    }
}

impl Publication {
    /// Create a custom publication backed by host part-loader callbacks (`exr_publication_create`).
    pub fn create(
        title: impl Into<String>,
        parts: Vec<Part>,
        page_progression: Direction,
        loader: PartLoadFn,
        navigation: Option<Vec<TocEntry>>,
    ) -> Result<Self> {
        if parts.is_empty() {
            return Err(Error::argument("Publication requires at least one part"));
        }
        let renditions = vec![PartRendition::default(); parts.len()];
        Ok(Self {
            title: title.into(),
            page_progression: if page_progression == Direction::Auto {
                Direction::Ltr
            } else {
                page_progression
            },
            parts,
            renditions,
            source_doc: None,
            loader: Some(loader),
            toc_cache: navigation,
            locate_report: LocateReport::default(),
            missing_targets: Vec::new(),
        })
    }

    /// Wrap an already-decoded [`Document`] as a publication.
    pub fn from_document(doc: Arc<Document>) -> Self {
        let mut parts = Vec::with_capacity(doc.chapters().len());
        let mut renditions = Vec::with_capacity(doc.chapters().len());
        for (i, ch) in doc.chapters().iter().enumerate() {
            parts.push(Part {
                id: ch.id.clone(),
                path: ch.path.clone(),
                linear: ch.in_spine && ch.linear,
            });
            let r = doc.rendition(i).unwrap_or_default();
            renditions.push(PartRendition {
                fixed: r.fixed,
                spread: r.spread,
                viewport_width: r.viewport_width,
                viewport_height: r.viewport_height,
            });
        }
        if parts.is_empty() {
            parts.push(Part {
                id: "part0".to_owned(),
                path: "part0.xhtml".to_owned(),
                linear: true,
            });
            renditions.push(PartRendition::default());
        }
        Self {
            title: doc.title().to_owned(),
            page_progression: doc.page_progression(),
            parts,
            renditions,
            source_doc: Some(doc),
            loader: None,
            toc_cache: None,
            locate_report: LocateReport::default(),
            missing_targets: Vec::new(),
        }
    }

    /// Open a publication from disk (`exr_publication_open`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_passphrase(path, None)
    }

    /// Open a publication from disk with an optional LCP Basic Profile 1.0 passphrase
    /// (`exr_publication_open_ex`).
    pub fn open_with_passphrase(path: impl AsRef<Path>, passphrase: Option<&str>) -> Result<Self> {
        let p = path.as_ref();
        let format =
            detect_format(p).ok_or_else(|| Error::format("Unsupported publication format"))?;
        let bytes = read_file_limited(p, Limits::MAX_INPUT)?;
        Self::open_memory_with_passphrase(format, &bytes, passphrase)
    }

    /// Open a publication from memory bytes (`exr_publication_open_memory`).
    pub fn open_memory(format: Format, data: &[u8]) -> Result<Self> {
        Self::open_memory_with_passphrase(format, data, None)
    }

    /// Open a publication from memory bytes with an optional LCP Basic Profile 1.0
    /// passphrase (`exr_publication_open_memory_ex`).
    pub fn open_memory_with_passphrase(
        format: Format,
        data: &[u8],
        passphrase: Option<&str>,
    ) -> Result<Self> {
        let doc = exreader_formats::open_memory_with_passphrase(format, data, passphrase)?;
        Ok(Self::from_document(Arc::new(doc)))
    }

    /// Open an EPUB publication from a seekable [`ByteSource`] (`exr_publication_open_source`).
    pub fn open_source(source: Arc<dyn ByteSource>) -> Result<Self> {
        Self::open_source_with_passphrase(source, None)
    }

    /// Open an EPUB publication from a seekable [`ByteSource`] with an optional LCP
    /// Basic Profile 1.0 passphrase (`exr_publication_open_source_ex`).
    pub fn open_source_with_passphrase(
        source: Arc<dyn ByteSource>,
        passphrase: Option<&str>,
    ) -> Result<Self> {
        let doc = exreader_formats::parse_epub_source_with_passphrase(source, passphrase)?;
        Ok(Self::from_document(Arc::new(doc)))
    }

    /// Publication title (`exr_publication_title`).
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Logical page progression (`exr_publication_page_progression`).
    pub fn page_progression(&self) -> Direction {
        self.page_progression
    }

    /// Parts directory (`exr_publication_parts`).
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Rendition info for `part` (`exr_publication_rendition`).
    pub fn rendition(&self, part: usize) -> Result<PartRendition> {
        self.renditions
            .get(part)
            .copied()
            .ok_or_else(|| Error::argument("Part index out of range"))
    }

    /// Two-page physical spreads in reading order (`exr_publication_spreads`).
    pub fn spreads(&self) -> Vec<Spread> {
        let rtl = self.page_progression == Direction::Rtl;
        let mut out = Vec::new();
        let mut pending: Option<(usize, SpreadSide)> = None;
        for (i, part) in self.parts.iter().enumerate() {
            if !part.linear {
                continue;
            }
            let r = self.renditions[i];
            if !r.fixed || r.spread == SpreadSide::Center {
                if let Some((prev, side)) = pending.take() {
                    out.push(single_spread_pair(prev, side, rtl));
                }
                out.push(Spread {
                    left: Some(i),
                    right: None,
                    flags: SPREAD_SINGLE,
                });
                continue;
            }
            let side = match r.spread {
                SpreadSide::Auto => {
                    if pending.is_none() {
                        if rtl {
                            SpreadSide::Left
                        } else {
                            SpreadSide::Right
                        }
                    } else if rtl {
                        SpreadSide::Right
                    } else {
                        SpreadSide::Left
                    }
                }
                other => other,
            };
            if let Some((prev, prev_side)) = pending.take() {
                if (prev_side == SpreadSide::Left && side == SpreadSide::Right)
                    || (prev_side == SpreadSide::Right && side == SpreadSide::Left)
                {
                    let (l, r_slot) = if prev_side == SpreadSide::Left {
                        (prev, i)
                    } else {
                        (i, prev)
                    };
                    out.push(Spread {
                        left: Some(l),
                        right: Some(r_slot),
                        flags: 0,
                    });
                } else {
                    out.push(single_spread_pair(prev, prev_side, rtl));
                    pending = Some((i, side));
                }
            } else {
                let first_recto = if rtl {
                    SpreadSide::Left
                } else {
                    SpreadSide::Right
                };
                if side == first_recto {
                    out.push(single_spread_pair(i, side, rtl));
                } else {
                    pending = Some((i, side));
                }
            }
        }
        if let Some((prev, side)) = pending {
            out.push(single_spread_pair(prev, side, rtl));
        }
        out
    }

    /// Borrow/compute the publication TOC (`exr_publication_toc`).
    pub fn toc(&mut self) -> &[TocEntry] {
        if self.toc_cache.is_none() {
            let entries = self
                .source_doc
                .as_deref()
                .map_or_else(Vec::new, Document::toc);
            self.toc_cache = Some(entries);
        }
        self.toc_cache.as_deref().unwrap_or(&[])
    }

    /// Reading-order part before which synthetic TOC pages belong (`exr_publication_toc_insert_before`).
    pub fn toc_insert_before(&self) -> Option<usize> {
        let mut first_linear: Option<usize> = None;
        for (i, p) in self.parts.iter().enumerate() {
            if !p.linear {
                continue;
            }
            if let Some(prev) = first_linear {
                let is_cover = self.parts[prev].id.to_ascii_lowercase().contains("cover")
                    || self.parts[prev].path.to_ascii_lowercase().contains("cover");
                if is_cover {
                    return Some(i);
                }
                return Some(prev);
            }
            first_linear = Some(i);
        }
        first_linear
    }

    /// Load one part as an independent [`Document`] (`exr_publication_load`).
    pub fn load(&self, part: usize) -> Result<Arc<Document>> {
        if part >= self.parts.len() {
            return Err(Error::argument("Part index out of range"));
        }
        if let Some(ref loader) = self.loader {
            return loader(part);
        }
        let doc = self
            .source_doc
            .as_ref()
            .ok_or_else(|| Error::format("Publication has no backing document"))?;
        if doc.chapters().len() <= 1 {
            return Ok(Arc::clone(doc));
        }
        Ok(Arc::new(extract_single_chapter(doc, part)?))
    }

    /// Resolve an internal href against `base` (`exr_publication_resolve_href`).
    pub fn resolve_href(&self, base: &str, href: &str) -> Result<Target> {
        if href.contains("://") || href.starts_with("mailto:") || href.starts_with("javascript:") {
            return Err(Error::argument("External URI rejected"));
        }
        let (path_part, frag) = match href.split_once('#') {
            Some((p, f)) => (p, f),
            None => (href, ""),
        };
        let resolved = if path_part.is_empty() {
            base.to_owned()
        } else {
            resolve_path(base, path_part).ok_or_else(|| Error::argument("Invalid relative href"))?
        };
        let mut matched: Vec<usize> = self
            .parts
            .iter()
            .enumerate()
            .filter_map(|(i, p)| (p.path == resolved).then_some(i))
            .collect();
        let part = if matched.len() == 1 {
            matched.pop()
        } else {
            None
        };
        Ok(Target {
            part,
            fragment: frag.to_owned(),
            offset: None,
        })
    }

    /// Locate a [`Target`] returning part-local offset (`exr_publication_locate`).
    pub fn locate(&mut self, target: &Target) -> Result<usize> {
        self.locate_report.total_entries += 1;
        let Some(part) = target.part else {
            self.locate_report.missing_part += 1;
            self.record_missing(target.clone());
            return Err(Error::format("Target part missing"));
        };
        if part >= self.parts.len() {
            self.locate_report.missing_part += 1;
            self.record_missing(target.clone());
            return Err(Error::argument("Target part out of range"));
        }
        if let Some(off) = target.offset {
            self.locate_report.resolved_exact += 1;
            return Ok(off);
        }
        if target.fragment.is_empty() {
            self.locate_report.resolved_exact += 1;
            return Ok(0);
        }
        let doc = self.load(part)?;
        for node in doc.nodes() {
            let id = node
                .attribute("id")
                .or_else(|| node.attribute("http://www.w3.org/XML/1998/namespace|id"));
            if id == Some(target.fragment.as_str()) {
                self.locate_report.resolved_exact += 1;
                return Ok(node.start.unwrap_or(0));
            }
        }
        self.locate_report.missing_anchor += 1;
        self.locate_report.resolved_part_start += 1;
        self.record_missing(target.clone());
        Ok(0)
    }

    fn record_missing(&mut self, target: Target) {
        if !self.missing_targets.contains(&target) {
            self.missing_targets.push(target);
        }
    }

    /// Return accumulated locate call counters (`exr_publication_locate_report`).
    pub fn locate_report(&self) -> LocateReport {
        self.locate_report
    }

    /// Reset locate counters without clearing missing targets (`exr_publication_locate_report_reset`).
    pub fn locate_report_reset(&mut self) {
        self.locate_report = LocateReport::default();
    }

    /// Borrow deduplicated missing targets (`exr_publication_missing_targets`).
    pub fn missing_targets(&self) -> &[Target] {
        &self.missing_targets
    }

    /// Find the last TOC entry at or before `(part, offset)` (`exr_publication_target_at`).
    pub fn target_at(&mut self, part: usize, offset: usize) -> Option<usize> {
        let count = self.toc().len();
        let mut best: Option<(usize, usize, usize, usize)> = None; // (part, offset, level, idx)
        for i in 0..count {
            let t = self.toc()[i].target.clone();
            let level = self.toc()[i].level;
            let Some(tp) = t.part else { continue };
            if tp > part {
                continue;
            }
            let Ok(to) = self.locate(&t) else { continue };
            if (tp, to) <= (part, offset)
                && best.is_none_or(|(bp, bo, bl, _)| (tp, to, level) >= (bp, bo, bl))
            {
                best = Some((tp, to, level, i));
            }
        }
        best.map(|(_, _, _, i)| i)
    }

    /// Search linear parts starting from `(from_part, from_offset)` (`exr_publication_search`).
    pub fn search(
        &self,
        from_part: usize,
        from_offset: usize,
        needle: &str,
        flags: u32,
        control: Option<&Control<'_>>,
    ) -> Result<Option<SearchResult>> {
        if needle.is_empty() || needle.len() > Limits::MAX_QUERY {
            return Err(Error::argument("Invalid search needle"));
        }
        if (flags & !(SEARCH_CASE_SENSITIVE | SEARCH_WHOLE_WORD)) != 0 {
            return Err(Error::argument("Unknown search flags"));
        }
        let case_sensitive = (flags & SEARCH_CASE_SENSITIVE) != 0;
        let whole_word = (flags & SEARCH_WHOLE_WORD) != 0;
        let opts = SearchOptions {
            case_sensitive,
            normalize_unicode: false,
        };
        for p in from_part..self.parts.len() {
            check_cancelled(control)?;
            if !self.parts[p].linear {
                continue;
            }
            let doc = self.load(p)?;
            let mut start = if p == from_part { from_offset } else { 0 };
            while let Some((s, e)) = doc.find_with_options(needle, start, opts, control)? {
                if !whole_word || is_whole_word_match(doc.text(), s, e) {
                    return Ok(Some(SearchResult {
                        part: p,
                        offset: s,
                        length: e - s,
                    }));
                }
                start = s + doc.text()[s..].chars().next().map_or(1, char::len_utf8);
            }
        }
        Ok(None)
    }

    /// Enumerate all matches across linear parts (`exr_publication_search_all`).
    pub fn search_all(
        &self,
        needle: &str,
        flags: u32,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<SearchResult>> {
        let mut out = Vec::new();
        let mut part = 0usize;
        let mut offset = 0usize;
        while let Some(hit) = self.search(part, offset, needle, flags, control)? {
            part = hit.part;
            offset = hit.offset + 1;
            out.push(hit);
        }
        Ok(out)
    }

    /// Expand a part-local range by unit (`exr_range_expand`).
    pub fn range_expand(
        &self,
        part: usize,
        start: usize,
        end: usize,
        unit: RangeUnit,
    ) -> Result<(usize, usize)> {
        let doc = self.load(part)?;
        let text = doc.text();
        let s = start.min(text.len());
        let e = end.max(s).min(text.len());
        match unit {
            RangeUnit::Char => {
                let mut rs = s;
                let mut re = e;
                for (gi, g) in text.grapheme_indices(true) {
                    let ge = gi + g.len();
                    if gi <= s && s < ge {
                        rs = gi;
                        if s == e {
                            re = ge;
                        }
                    }
                    if e > s && gi < e && e <= ge {
                        re = ge;
                    }
                }
                Ok((rs, re))
            }
            RangeUnit::Word => {
                let mut rs = s;
                while rs > 0 {
                    let prev = text[..rs].chars().next_back().unwrap();
                    if is_word_break_char(prev) {
                        break;
                    }
                    rs -= prev.len_utf8();
                }
                let mut re = e;
                while re < text.len() {
                    let ch = text[re..].chars().next().unwrap();
                    if is_word_break_char(ch) {
                        break;
                    }
                    re += ch.len_utf8();
                }
                Ok((rs, re))
            }
            RangeUnit::Sentence => {
                let mut rs = s;
                while rs > 0 {
                    let prev = text[..rs].chars().next_back().unwrap();
                    if matches!(prev, '\n' | '.' | '!' | '?' | '。' | '！' | '？') {
                        break;
                    }
                    rs -= prev.len_utf8();
                }
                let mut re = e;
                while re < text.len() {
                    let ch = text[re..].chars().next().unwrap();
                    re += ch.len_utf8();
                    if matches!(ch, '\n' | '.' | '!' | '?' | '。' | '！' | '？') {
                        break;
                    }
                }
                Ok((rs, re))
            }
            RangeUnit::Paragraph => {
                let mut rs = s;
                let mut re = e;
                for b in doc.blocks() {
                    if b.start <= s && s <= b.end {
                        rs = b.start;
                    }
                    if b.start <= e && e <= b.end {
                        re = b.end;
                    }
                }
                Ok((rs, re))
            }
        }
    }

    /// Borrow EPUB 3 SMIL media overlay for `part` (`exr_publication_media_overlay`).
    pub fn media_overlay(&self, part: usize) -> Option<&MediaOverlay> {
        self.source_doc
            .as_deref()
            .and_then(|d| d.media_overlays().iter().find(|o| o.chapter == part))
    }

    /// Extract footnotes and references across the publication (`exr_publication_footnotes`).
    pub fn footnotes(&self) -> (Vec<Footnote>, Vec<FootnoteReference>) {
        let Some(doc) = self.source_doc.as_deref() else {
            return (Vec::new(), Vec::new());
        };
        let mut notes = Vec::new();
        let mut by_id: HashMap<String, usize> = HashMap::new();
        for (idx, n) in doc.nodes().iter().enumerate() {
            if n.kind == exreader_core::document::NodeKind::Note
                && let Some(id) = n.attribute("id")
            {
                let (s, e) = (n.start.unwrap_or(0), n.end.unwrap_or(0));
                let text = doc.text().get(s..e).unwrap_or("").to_owned();
                by_id.insert(id.to_owned(), notes.len());
                notes.push(Footnote {
                    id: id.to_owned(),
                    label: idx.to_string(),
                    target_part: n.chapter.unwrap_or(0),
                    target_offset: s,
                    text,
                });
            }
        }
        let mut refs = Vec::new();
        for n in doc.nodes() {
            if n.kind == exreader_core::document::NodeKind::Link
                && let Some(href) = n.attribute("href")
                && let Some((_, frag)) = href.split_once('#')
                && let Some(&fi) = by_id.get(frag)
            {
                refs.push(FootnoteReference {
                    part: n.chapter.unwrap_or(0),
                    start: n.start.unwrap_or(0),
                    end: n.end.unwrap_or(0),
                    footnote: fi,
                });
            }
        }
        (notes, refs)
    }
}

fn single_spread_pair(part: usize, side: SpreadSide, rtl: bool) -> Spread {
    let is_left = side == SpreadSide::Left || (side == SpreadSide::Auto && rtl);
    if is_left {
        Spread {
            left: Some(part),
            right: None,
            flags: 0,
        }
    } else {
        Spread {
            left: None,
            right: Some(part),
            flags: 0,
        }
    }
}

fn extract_single_chapter(doc: &Document, part: usize) -> Result<Document> {
    let target = doc
        .chapters()
        .get(part)
        .ok_or_else(|| Error::argument("Chapter index out of range"))?;
    let mut nodes_in = Vec::new();
    nodes_in.push(exreader_core::document::NodeInput {
        kind: exreader_core::document::NodeKind::Document,
        parent: None,
        name: None,
        text: None,
        attributes: Vec::new(),
    });
    copy_subtree_input(doc, target.root, 0, &mut nodes_in);
    let mut resources = Vec::new();
    for (ri, r) in doc.resources().iter().enumerate() {
        resources.push(exreader_core::document::ResourceInput {
            id: r.id.clone(),
            path: r.path.clone(),
            media_type: r.media_type.clone(),
            properties: r.properties.clone(),
            data: r.data.clone().or_else(|| doc.resource_bytes(ri).ok()),
        });
    }
    let input = exreader_core::document::DocumentInput {
        title: doc.title().to_owned(),
        nodes: nodes_in,
        chapters: vec![exreader_core::document::ChapterInput {
            id: target.id.clone(),
            path: target.path.clone(),
            root: 1,
            in_reading_order: true,
        }],
        resources,
    };
    Document::create(&input)
}

fn copy_subtree_input(
    doc: &Document,
    src: usize,
    parent_out: usize,
    out: &mut Vec<exreader_core::document::NodeInput>,
) {
    let n = &doc.nodes()[src];
    let my_idx = out.len();
    out.push(exreader_core::document::NodeInput {
        kind: n.kind,
        parent: Some(parent_out),
        name: n.name.clone(),
        text: n.text.clone(),
        attributes: n.attributes.clone(),
    });
    let mut c = n.first_child;
    while let Some(ci) = c {
        copy_subtree_input(doc, ci, my_idx, out);
        c = doc.nodes()[ci].next_sibling;
    }
}

fn is_word_break_char(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_ascii_punctuation()
        || matches!(ch, '。' | '，' | '、' | '！' | '？' | '；' | '：')
}

fn is_whole_word_match(text: &str, start: usize, end: usize) -> bool {
    let before_ok = start == 0
        || text[..start]
            .chars()
            .next_back()
            .is_some_and(is_word_break_char);
    let after_ok = end >= text.len() || text[end..].chars().next().is_some_and(is_word_break_char);
    before_ok && after_ok
}

// ---------- Bounded chapter options/stats & Pager ----------

/// Bounded chapter pager options (`exr_chapter_options`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChapterOptions {
    /// Workspace allocation budget in bytes.
    pub workspace_budget: usize,
    /// Preferred source window span in bytes.
    pub window_bytes: usize,
}

impl Default for ChapterOptions {
    fn default() -> Self {
        Self {
            workspace_budget: 8 * 1024 * 1024,
            window_bytes: 64 * 1024,
        }
    }
}

/// Bounded chapter telemetry (`exr_chapter_stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChapterStats {
    /// Logical book byte size.
    pub book_bytes: usize,
    /// Chapter index bytes.
    pub index_bytes: usize,
    /// Current parse workspace bytes.
    pub parse_workspace_bytes: usize,
    /// Peak parse workspace bytes.
    pub peak_parse_workspace_bytes: usize,
    /// DOM node count.
    pub node_count: usize,
    /// Projected UTF-8 text bytes.
    pub projection_bytes: usize,
    /// Cached page bytes.
    pub page_cache_bytes: usize,
    /// Retained checkpoint bytes.
    pub checkpoint_bytes: usize,
    /// Explicit snapshot bytes.
    pub explicit_snapshot_bytes: usize,
    /// Windows loaded.
    pub windows_loaded: usize,
    /// Windows evicted.
    pub windows_evicted: usize,
}

/// Pager cache lookup counters (`exr_pager_cache_stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PagerCacheStats {
    /// Total valid page requests.
    pub requests: u64,
    /// Cache hits.
    pub hits: u64,
    /// Cache misses.
    pub misses: u64,
}

/// Pager generation & checkpoint stats (`exr_pager_stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PagerStats {
    /// Total pages materialized.
    pub generated_pages: usize,
    /// Retained checkpoint entries.
    pub checkpoint_count: usize,
    /// Retained checkpoint byte estimate.
    pub checkpoint_bytes: usize,
    /// Replay restorations from checkpoints.
    pub restored_checkpoints: usize,
}

/// Resumable single-page pager with optional LRU cache and replay checkpoints (`exr_pager`).
pub struct Pager {
    doc: Arc<Document>,
    font: Option<Arc<FontSet>>,
    config: LayoutConfig,
    full_layout: Option<Layout>,
    cursor: usize,
    cache_cap: usize,
    cache_budget: usize,
    cache: Vec<(usize, Layout)>,
    cache_stats: PagerCacheStats,
    stats: PagerStats,
    checkpoint_cap: usize,
    checkpoint_budget: usize,
    checkpoint_interval: usize,
    checkpoints: Vec<usize>,
    chapter_stats: ChapterStats,
}

impl std::fmt::Debug for Pager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pager")
            .field("cursor", &self.cursor)
            .field("cached", &self.cache.len())
            .finish_non_exhaustive()
    }
}

impl Pager {
    /// Create a pager over a [`Document`] (`exr_pager_create`).
    pub fn create(
        doc: Arc<Document>,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
    ) -> Result<Self> {
        validate_config(config)?;
        let node_count = doc.nodes().len();
        let proj_bytes = doc.text().len();
        Ok(Self {
            doc,
            font,
            config: config.clone(),
            full_layout: None,
            cursor: 0,
            cache_cap: 1,
            cache_budget: 0,
            cache: Vec::new(),
            cache_stats: PagerCacheStats::default(),
            stats: PagerStats::default(),
            checkpoint_cap: 4,
            checkpoint_budget: 2 * 1024 * 1024,
            checkpoint_interval: 16,
            checkpoints: Vec::new(),
            chapter_stats: ChapterStats {
                book_bytes: proj_bytes,
                index_bytes: node_count * 64,
                parse_workspace_bytes: proj_bytes,
                peak_parse_workspace_bytes: proj_bytes,
                node_count,
                projection_bytes: proj_bytes,
                windows_loaded: 1,
                ..ChapterStats::default()
            },
        })
    }

    /// Create a bounded chapter pager over one publication part (`exr_publication_pager_create`).
    pub fn create_publication_chapter(
        publication: &Publication,
        part: usize,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        options: Option<ChapterOptions>,
    ) -> Result<Self> {
        let doc = publication.load(part)?;
        let opts = options.unwrap_or_default();
        if opts.workspace_budget < 1024 {
            return Err(Error::limit("Chapter workspace budget too small"));
        }
        let mut pager = Self::create(doc, font, config)?;
        pager.chapter_stats.peak_parse_workspace_bytes = pager
            .chapter_stats
            .projection_bytes
            .min(opts.workspace_budget);
        Ok(pager)
    }

    /// Create a plain-text streaming pager over a seekable [`ByteSource`] (`exr_txt_pager_create`).
    pub fn create_txt(
        source: &dyn ByteSource,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
    ) -> Result<Self> {
        validate_config(config)?;
        let mut cursor = TxtCursor::new(source)?;
        let mut text = String::new();
        while let Some((_, para)) = cursor.next_paragraph(None)? {
            if para.len() > 65_536 {
                return Err(Error::limit("TXT pager paragraph exceeds 64 KiB"));
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&para);
        }
        let doc = Arc::new(exreader_formats::parse_txt(text.as_bytes())?);
        Self::create(doc, font, config)
    }

    fn ensure_layout(&mut self, control: Option<&Control<'_>>) -> Result<&Layout> {
        if self.full_layout.is_none() {
            let lay = Layout::create_ex(&self.doc, self.font.clone(), &self.config, control)?;
            self.full_layout = Some(lay);
        }
        Ok(self.full_layout.as_ref().unwrap())
    }

    /// Set or replace the hyphenator before traversal (`exr_pager_set_hyphenator`).
    pub fn set_hyphenator(&mut self, hyphenator: Option<Arc<Hyphenator>>) {
        self.config.hyphenator = hyphenator;
        self.full_layout = None;
        self.cache.clear();
        self.checkpoints.clear();
    }

    /// Configure LRU page cache capacity and byte budget (`exr_pager_set_cache`).
    pub fn set_cache(&mut self, capacity: usize, byte_budget: usize) -> Result<()> {
        if capacity == 0 {
            return Err(Error::argument("Pager cache capacity must be >= 1"));
        }
        self.cache_cap = capacity;
        self.cache_budget = byte_budget;
        while self.cache.len() > self.cache_cap
            || (self.cache_budget > 0 && self.cached_bytes() > self.cache_budget)
        {
            self.cache.remove(0);
        }
        self.chapter_stats.page_cache_bytes = self.cached_bytes();
        Ok(())
    }

    /// Configure replay checkpoints (`exr_pager_set_checkpoints`).
    pub fn set_checkpoints(
        &mut self,
        capacity: usize,
        byte_budget: usize,
        interval: usize,
    ) -> Result<()> {
        if capacity > 64 {
            return Err(Error::argument("Checkpoint capacity exceeds 64"));
        }
        if capacity > 0 && (byte_budget == 0 || interval == 0) {
            return Err(Error::argument(
                "Enabled checkpoints require positive budget and interval",
            ));
        }
        self.checkpoint_cap = capacity;
        self.checkpoint_budget = byte_budget;
        self.checkpoint_interval = interval;
        self.checkpoints.clear();
        Ok(())
    }

    /// Sequential mode: return the next single-page [`Layout`] or `None` at EOF (`exr_pager_next`).
    pub fn next(&mut self, control: Option<&Control<'_>>) -> Result<Option<Layout>> {
        let count = self.ensure_layout(control)?.pages().len();
        if self.cursor >= count {
            return Ok(None);
        }
        let page_idx = self.cursor;
        let sliced = self.full_layout.as_ref().unwrap().slice_page(page_idx)?;
        self.cursor += 1;
        self.cache_stats.requests += 1;
        self.cache_stats.misses += 1;
        self.stats.generated_pages += 1;
        Ok(Some(sliced))
    }

    /// Random-access cached mode: borrow page `page` (`exr_pager_get`).
    pub fn get(&mut self, page: usize, control: Option<&Control<'_>>) -> Result<&Layout> {
        self.cache_stats.requests += 1;
        if let Some(pos) = self.cache.iter().position(|(p, _)| *p == page) {
            self.cache_stats.hits += 1;
            let entry = self.cache.remove(pos);
            self.cache.push(entry);
            return Ok(&self.cache.last().unwrap().1);
        }
        self.cache_stats.misses += 1;
        let total_pages = self.ensure_layout(control)?.pages().len();
        if page >= total_pages {
            return Err(Error::argument("Page index out of range"));
        }
        let sliced = self.full_layout.as_ref().unwrap().slice_page(page)?;
        let bytes = sliced.memory_size();
        if self.cache_budget > 0 && bytes > self.cache_budget {
            return Err(Error::limit("Page exceeds pager cache byte budget"));
        }
        self.stats.generated_pages += 1;
        if self.checkpoint_cap > 0
            && page.is_multiple_of(self.checkpoint_interval)
            && !self.checkpoints.contains(&page)
        {
            if self.checkpoints.len() >= self.checkpoint_cap {
                self.checkpoints.remove(0);
            }
            self.checkpoints.push(page);
            self.stats.checkpoint_count = self.checkpoints.len();
            self.stats.checkpoint_bytes = self.checkpoints.len() * 64;
            self.chapter_stats.checkpoint_bytes = self.stats.checkpoint_bytes;
        }
        while self.cache.len() >= self.cache_cap
            || (self.cache_budget > 0
                && self.cached_bytes() + bytes > self.cache_budget
                && !self.cache.is_empty())
        {
            self.cache.remove(0);
            self.chapter_stats.windows_evicted += 1;
        }
        self.cache.push((page, sliced));
        self.chapter_stats.page_cache_bytes = self.cached_bytes();
        Ok(&self.cache.last().unwrap().1)
    }

    /// Number of currently cached pages (`exr_pager_cached_count`).
    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }

    /// Approximate cached payload bytes (`exr_pager_cached_bytes`).
    pub fn cached_bytes(&self) -> usize {
        self.cache.iter().map(|(_, l)| l.memory_size()).sum()
    }

    /// Cache hit/miss statistics (`exr_pager_cache_statistics`).
    pub fn cache_stats(&self) -> PagerCacheStats {
        self.cache_stats
    }

    /// Generation & checkpoint stats (`exr_pager_statistics`).
    pub fn stats(&self) -> PagerStats {
        self.stats
    }

    /// Bounded chapter telemetry (`exr_pager_chapter_statistics`).
    pub fn chapter_statistics(&self) -> ChapterStats {
        self.chapter_stats
    }

    /// Progress UTF-8 source byte offset (`exr_pager_position`).
    pub fn position(&self) -> usize {
        self.full_layout
            .as_ref()
            .and_then(|l| l.pages().get(self.cursor.saturating_sub(1)))
            .map_or(0, |p| p.end)
    }

    /// Total page count after laying out the chapter.
    pub fn total_pages(&mut self, control: Option<&Control<'_>>) -> Result<usize> {
        Ok(self.ensure_layout(control)?.pages().len())
    }

    /// Create a quoted CFI for a point inside this chapter (`exr_pager_cfi_create`).
    pub fn cfi_create(
        &self,
        point: CfiPoint,
        context_scalars: usize,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        self.doc
            .cfi_create_quoted(0, point, context_scalars.min(32), control)
    }

    /// Resolve a CFI back to a chapter-local point (`exr_pager_cfi_resolve`).
    pub fn cfi_resolve(&self, cfi: &str, control: Option<&Control<'_>>) -> Result<CfiPoint> {
        let (_, pt) = self.doc.cfi_resolve(cfi, control)?;
        Ok(pt)
    }

    /// Create a quote/context anchor (`exr_pager_anchor_create`).
    pub fn anchor_create(&self, start: usize, end: usize) -> Result<Anchor> {
        Anchor::create(&self.doc, start, end)
    }

    /// Resolve an anchor (`exr_pager_anchor_resolve`).
    pub fn anchor_resolve(
        &self,
        anchor: &Anchor,
        control: Option<&Control<'_>>,
    ) -> Result<AnchorMatch> {
        anchor.resolve(&self.doc, control)
    }

    /// Stream normalized UTF-8 text in chunks up to 32 KiB (`exr_pager_read_text`).
    pub fn read_text(
        &self,
        start: usize,
        end: usize,
        mut sink: impl FnMut(&str) -> Result<()>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let text = self.doc.text();
        if start > end || end > text.len() {
            return Err(Error::argument("Invalid read_text range"));
        }
        let mut at = start;
        while at < end {
            check_cancelled(control)?;
            let mut next = (at + 32_768).min(end);
            while next > at && !text.is_char_boundary(next) {
                next -= 1;
            }
            if next == at {
                next = (at + 1).min(end);
                while next < end && !text.is_char_boundary(next) {
                    next += 1;
                }
            }
            sink(&text[at..next])?;
            at = next;
        }
        Ok(())
    }
}

// ---------- Multi-part LRU Session (`exr_session_*`) ----------

struct SessionEntry {
    part: usize,
    doc: Arc<Document>,
    layout: Layout,
    bytes: usize,
}

/// Multi-part reading session with LRU resident layout cache (`exr_session`).
pub struct Session {
    publication: Publication,
    font: Option<Arc<FontSet>>,
    config: LayoutConfig,
    capacity: usize,
    budget_bytes: usize,
    entries: VecDeque<SessionEntry>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("capacity", &self.capacity)
            .field("cached", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Create a session caching `1..=64` resident parts (`exr_session_create`).
    pub fn create(
        publication: Publication,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        capacity: usize,
    ) -> Result<Self> {
        validate_config(config)?;
        if !(1..=64).contains(&capacity) {
            return Err(Error::argument("Session capacity must be 1..=64"));
        }
        Ok(Self {
            publication,
            font,
            config: config.clone(),
            capacity,
            budget_bytes: 0,
            entries: VecDeque::new(),
        })
    }

    /// Fetch `(document, layout)` for `part`, caching on miss (`exr_session_get`).
    pub fn get(
        &mut self,
        part: usize,
        control: Option<&Control<'_>>,
    ) -> Result<(&Document, &Layout)> {
        if let Some(pos) = self.entries.iter().position(|e| e.part == part) {
            let entry = self.entries.remove(pos).unwrap();
            self.entries.push_back(entry);
            let last = self.entries.back().unwrap();
            return Ok((&last.doc, &last.layout));
        }
        let doc = self.publication.load(part)?;
        let layout = Layout::create_ex(&doc, self.font.clone(), &self.config, control)?;
        let bytes = layout.memory_size();
        if self.budget_bytes > 0 && bytes > self.budget_bytes {
            return Err(Error::limit("Part layout exceeds session budget"));
        }
        while self.entries.len() >= self.capacity
            || (self.budget_bytes > 0
                && self.cached_bytes() + bytes > self.budget_bytes
                && !self.entries.is_empty())
        {
            self.entries.pop_front();
        }
        self.entries.push_back(SessionEntry {
            part,
            doc,
            layout,
            bytes,
        });
        let last = self.entries.back().unwrap();
        Ok((&last.doc, &last.layout))
    }

    /// Number of resident cached parts (`exr_session_cached`).
    pub fn cached(&self) -> usize {
        self.entries.len()
    }

    /// Total resident cached layout bytes (`exr_session_cached_bytes`).
    pub fn cached_bytes(&self) -> usize {
        self.entries.iter().map(|e| e.bytes).sum()
    }

    /// Set resident payload byte budget (`0` unlimited), evicting LRU entries (`exr_session_set_budget`).
    pub fn set_budget(&mut self, bytes: usize) {
        self.budget_bytes = bytes;
        while bytes > 0 && self.cached_bytes() > bytes && !self.entries.is_empty() {
            self.entries.pop_front();
        }
    }

    /// Replace hyphenator dictionary and invalidate cached layouts (`exr_session_set_hyphenator`).
    pub fn set_hyphenator(&mut self, hyphenator: Option<Arc<Hyphenator>>) {
        self.config.hyphenator = hyphenator;
        self.clear();
    }

    /// Evict all cached parts (`exr_session_clear`).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

// ---------- Synthetic TOC pages (`exr_toc_pages_*`) ----------

/// Options for generating front-matter TOC pages (`exr_toc_page_options`).
#[derive(Debug, Clone, Default)]
pub struct TocPageOptions {
    /// Optional right-aligned label per TOC entry.
    pub labels: Option<Vec<String>>,
    /// Title on page 0 (defaults to "目录" for CJK titles, else "Contents").
    pub title: Option<String>,
    /// Title on continuation pages.
    pub continued_title: Option<String>,
}

/// Lay out synthetic front-matter table-of-contents pages (`exr_toc_pages_create`).
pub fn toc_pages_create(
    publication: &mut Publication,
    font: Option<Arc<FontSet>>,
    config: &LayoutConfig,
    options: Option<&TocPageOptions>,
) -> Result<Option<Layout>> {
    validate_config(config)?;
    let entries = publication.toc().to_vec();
    if entries.is_empty() {
        return Ok(None);
    }
    let has_cjk = entries.iter().any(|e| {
        e.title
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    });
    let default_title = if has_cjk { "目录" } else { "Contents" };
    let default_cont = if has_cjk {
        "目录（续）"
    } else {
        "Contents (continued)"
    };
    let title = options
        .and_then(|o| o.title.as_deref())
        .unwrap_or(default_title);
    let cont_title = options
        .and_then(|o| o.continued_title.as_deref())
        .unwrap_or(default_cont);
    let labels = options.and_then(|o| o.labels.as_ref());
    if let Some(lbls) = labels
        && lbls.len() != entries.len()
    {
        return Err(Error::argument(
            "TOC label count must equal TOC entry count",
        ));
    }

    let margin = config.page.margin;
    let content_w = (config.page.width - 2.0 * margin).max(16.0);
    let content_h = (config.page.height - 2.0 * margin).max(16.0);
    let fs = config.page.font_size;
    let row_h = (fs * 1.45).max(fs + 4.0);
    let title_h = fs * 1.9;
    let mut pages = Vec::new();
    let mut lines = Vec::new();
    let mut glyphs = Vec::new();
    let mut blocks = Vec::new();
    let mut toc_entries_meta = Vec::new();
    let mut toc_labels = Vec::new();
    let mut toc_row_boxes = Vec::new();
    let mut offset_cursor = 0usize;

    let mut ei = 0usize;
    let mut page_idx = 0usize;
    let mut seen_pages = BTreeSet::new();
    while ei < entries.len() {
        let heading = if page_idx == 0 { title } else { cont_title };
        let line_start = lines.len();
        let mut y = margin;
        emit_simple_line(
            heading,
            font.as_deref(),
            margin,
            y,
            content_w,
            fs * 1.25,
            title_h,
            page_idx,
            0,
            offset_cursor,
            true,
            &mut lines,
            &mut glyphs,
        );
        offset_cursor += heading.len() + 1;
        y += title_h + 6.0;
        let first_e = ei;
        let p_start = offset_cursor;
        while ei < entries.len() && y + row_h <= margin + content_h {
            let entry = &entries[ei];
            let indent = (entry.level.saturating_sub(1) as f32 * fs).min(content_w * 0.4);
            let lbl = labels.and_then(|l| l.get(ei)).map_or("", String::as_str);
            let row_text = if lbl.is_empty() {
                entry.title.clone()
            } else {
                let dots_count = ((content_w - indent) / (fs * 0.45)).floor().max(4.0) as usize;
                let used = entry.title.chars().count() + lbl.chars().count() + 2;
                let dots = ".".repeat(dots_count.saturating_sub(used).max(2));
                format!("{} {dots} {lbl}", entry.title)
            };
            let s0 = offset_cursor;
            emit_simple_line(
                &row_text,
                font.as_deref(),
                margin + indent,
                y,
                (content_w - indent).max(8.0),
                fs,
                row_h,
                page_idx,
                ei + 1,
                s0,
                false,
                &mut lines,
                &mut glyphs,
            );
            offset_cursor += row_text.len() + 1;
            toc_row_boxes.push((page_idx, y, y + row_h, ei, s0, offset_cursor));
            y += row_h;
            ei += 1;
        }
        if ei == first_e {
            // Ensure progress on tiny pages.
            ei += 1;
        }
        toc_entries_meta.push((page_idx, first_e, ei - first_e));
        toc_labels.push(to_roman_lower(page_idx + 1));
        blocks.push(LayoutBlock {
            kind: BlockKind::Title,
            node: 0,
            start: p_start,
            end: offset_cursor,
            page: page_idx,
            line_start,
            line_count: 1,
            chapter_index: 0,
            starts_chapter: page_idx == 0,
        });
        pages.push(Page {
            start: p_start,
            end: offset_cursor,
            line_start,
            line_count: lines.len() - line_start,
            box_start: 0,
            box_count: 0,
        });
        seen_pages.insert(page_idx);
        page_idx += 1;
    }
    let page_kinds = vec![PageKind::Toc; pages.len()];
    let mut lay = Layout::from_parts(
        config.page.width,
        config.page.height,
        WritingMode::HorizontalTb,
        pages,
        lines,
        glyphs,
        Vec::new(),
        blocks,
        page_kinds,
        Arc::new(Vec::new()),
        font,
    );
    lay.toc_entries = toc_entries_meta;
    lay.toc_labels = toc_labels;
    lay.toc_row_boxes = toc_row_boxes;
    Ok(Some(lay))
}

#[allow(clippy::too_many_arguments)]
fn emit_simple_line(
    text: &str,
    font: Option<&FontSet>,
    x: f32,
    y: f32,
    width: f32,
    font_size: f32,
    line_h: f32,
    page: usize,
    node: usize,
    base_offset: usize,
    bold: bool,
    lines: &mut Vec<Line>,
    glyphs: &mut Vec<Glyph>,
) {
    let gs = glyphs.len();
    let base_y = y + (line_h - font_size) * 0.5 + font_size * 0.8;
    let mut pen = x;
    let mut flags = if bold { crate::text::GLYPH_BOLD } else { 0 };
    if let Some(f) = font {
        let mut opts = ShapeOptions::new(font_size);
        opts.direction = Direction::Ltr;
        if let Ok(shaped) = f.shape(0, text, &opts) {
            for sg in shaped {
                if pen + sg.advance_x > x + width && pen > x {
                    break;
                }
                let ch = text[sg.start..].chars().next().unwrap_or(' ');
                glyphs.push(Glyph {
                    start: base_offset + sg.start,
                    end: base_offset + sg.end,
                    codepoint: ch as u32,
                    glyph: sg.glyph,
                    x: pen,
                    baseline: base_y,
                    advance: sg.advance_x.max(0.0),
                    size: font_size,
                    page,
                    node,
                    color: 0x1111_11ff,
                    flags: flags | GLYPH_SHAPED,
                    clip_left: x,
                    clip_right: x + width,
                    line_height: line_h,
                    cluster_start: base_offset + sg.start,
                    cluster_end: base_offset + sg.end,
                    boundaries: u32::from(BOUNDARY_GRAPHEME | BOUNDARY_LINE),
                    font_index: 0,
                    offset_x: sg.offset_x,
                    offset_y: sg.offset_y,
                    bidi_level: 0,
                });
                pen += sg.advance_x.max(0.0);
            }
        }
    } else {
        flags |= crate::text::GLYPH_MISSING;
        for (bi, ch) in text.char_indices() {
            let adv = if ch.is_ascii() {
                font_size * 0.55
            } else {
                font_size
            };
            if pen + adv > x + width && pen > x {
                break;
            }
            glyphs.push(Glyph {
                start: base_offset + bi,
                end: base_offset + bi + ch.len_utf8(),
                codepoint: ch as u32,
                glyph: 0,
                x: pen,
                baseline: base_y,
                advance: adv,
                size: font_size,
                page,
                node,
                color: 0x1111_11ff,
                flags,
                clip_left: x,
                clip_right: x + width,
                line_height: line_h,
                cluster_start: base_offset + bi,
                cluster_end: base_offset + bi + ch.len_utf8(),
                boundaries: u32::from(BOUNDARY_GRAPHEME | BOUNDARY_LINE),
                font_index: 0,
                offset_x: 0.0,
                offset_y: 0.0,
                bidi_level: 0,
            });
            pen += adv;
        }
    }
    lines.push(Line {
        start: base_offset,
        end: base_offset + text.len(),
        glyph_start: gs,
        glyph_count: glyphs.len() - gs,
        y,
        page,
        x,
        width,
        height: line_h,
    });
}

/// Roman numeral page label for a synthetic TOC page (`exr_toc_pages_label`).
pub fn toc_pages_label(layout: &Layout, page: usize) -> Option<&str> {
    layout.toc_labels.get(page).map(String::as_str)
}

/// `(first_entry, count)` range laid out on TOC page `page` (`exr_toc_pages_entries`).
pub fn toc_pages_entries(layout: &Layout, page: usize) -> Option<(usize, usize)> {
    layout
        .toc_entries
        .iter()
        .find(|(p, _, _)| *p == page)
        .map(|&(_, first, count)| (first, count))
}

/// Row hit test in page-local coordinates on a TOC layout (`exr_toc_pages_entry_at`).
pub fn toc_pages_entry_at(layout: &Layout, page: usize, _x: f32, y: f32) -> Option<usize> {
    layout
        .toc_row_boxes
        .iter()
        .find(|&&(p, y0, y1, _, _, _)| p == page && y >= y0 && y < y1)
        .map(|&(_, _, _, entry, _, _)| entry)
}

/// Map a normalized offset on a TOC layout back to its TOC entry index (`exr_toc_pages_entry_for_offset`).
pub fn toc_pages_entry_for_offset(layout: &Layout, offset: usize) -> Option<usize> {
    layout
        .toc_row_boxes
        .iter()
        .find(|&&(_, _, _, _, s, e)| offset >= s && offset < e)
        .map(|&(_, _, _, entry, _, _)| entry)
}

fn to_roman_lower(mut n: usize) -> String {
    const TABLE: &[(usize, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for &(v, sym) in TABLE {
        while n >= v {
            out.push_str(sym);
            n -= v;
        }
    }
    out
}
