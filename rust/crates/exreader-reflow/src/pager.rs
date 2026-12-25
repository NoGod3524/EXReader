// SPDX-License-Identifier: MIT

//! Publications, spreads, navigation/TOC, search, range expansion, footnotes,
//! bounded pagers, checkpoints, LRU sessions, and synthetic TOC pages
//! mirroring `include/exr/layout.h` (`exr_publication_*`, `exr_pager_*`,
//! `exr_session_*`, `exr_toc_pages_*`).

mod chapter;

use chapter::ChapterReader;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use exreader_core::anchor::Anchor;
use exreader_core::cfi::CfiPoint;
use exreader_core::document::{
    DocNavigation, Document, LinkState, MediaOverlay, NodeKind, SpreadSide, Target, TocEntry,
};
use exreader_core::error::{Control, Error, Format, Limits, Result, check_cancelled};
use exreader_core::fixed::AnchorMatch;
use exreader_core::source::{ByteSource, FileSource, read_file_limited};
use exreader_core::text::{Direction, SearchOptions, link_case_equal, resolve_path, uri_decode};
use exreader_formats::txt::{TxtCheckpoint, TxtCursor};
use exreader_formats::{EpubIndex, detect_format, kf8::Kf8Index};
use unicode_segmentation::UnicodeSegmentation;

use crate::css::StyleSheet;
use crate::layout::{
    BlockKind, FlowBuilder, FlowCheckpoint, FlowSource, Layout, LayoutBlock, LayoutConfig, Line,
    Page, PageKind, validate_config,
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
    epub_index: Option<Arc<EpubIndex>>,
    kf8_index: Option<Arc<Kf8Index>>,
    txt_source: Option<Arc<dyn ByteSource>>,
    loader: Option<PartLoadFn>,
    toc_cache: Option<Vec<TocEntry>>,
    navigation_cache: Arc<Mutex<Option<Arc<Vec<DocNavigation>>>>>,
    overlays: Arc<[OnceLock<Option<MediaOverlay>>]>,
    busy: Arc<AtomicBool>,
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

struct BusyGuard<'a>(&'a AtomicBool);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
fn check_field(total: &mut usize, field: &str, max: usize) -> Result<()> {
    if field.len() > max || field.len() + 1 > Limits::MAX_DIRECTORY_STRING_BYTES - *total {
        return Err(Error::limit("Publication directory string limit exceeded"));
    }
    *total += field.len() + 1;
    Ok(())
}
fn check_directory(title: &str, parts: &[Part]) -> Result<usize> {
    if parts.len() > 10_000 {
        return Err(Error::limit("Publication exceeds 10000 parts"));
    }
    let mut total = 0;
    check_field(&mut total, title, 65_536)?;
    for part in parts {
        check_field(&mut total, &part.id, 65_536)?;
        check_field(&mut total, &part.path, 2046)?;
    }
    Ok(total)
}
impl Publication {
    fn enter_callback(&self) -> Result<BusyGuard<'_>> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return Err(Error::argument("Reentrant publication request"));
        }
        Ok(BusyGuard(&self.busy))
    }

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
        let title = title.into();
        let mut total = check_directory(&title, &parts)?;
        if let Some(nav) = &navigation {
            if nav.len() > 10_000 {
                return Err(Error::limit("Navigation exceeds 10000 entries"));
            }
            for entry in nav {
                if entry.target.part.is_some_and(|part| part >= parts.len()) {
                    return Err(Error::argument("Invalid navigation part"));
                }
                check_field(&mut total, &entry.title, 65_536)?;
                check_field(&mut total, &entry.target.fragment, 2046)?;
            }
        }
        let renditions = vec![PartRendition::default(); parts.len()];
        Ok(Self {
            title,
            page_progression: if page_progression == Direction::Auto {
                Direction::Ltr
            } else {
                page_progression
            },
            parts,
            renditions,
            source_doc: None,
            txt_source: None,
            kf8_index: None,
            epub_index: None,
            loader: Some(loader),
            toc_cache: navigation,
            navigation_cache: Arc::new(Mutex::new(None)),
            overlays: Arc::default(),
            busy: Arc::new(AtomicBool::new(false)),
            locate_report: LocateReport::default(),
            missing_targets: Vec::new(),
        })
    }

    /// Retain host-supplied, nested navigation without calling the part loader.
    /// A parent must precede its child and all resolved parts must exist.
    pub fn create_with_navigation(
        title: impl Into<String>,
        parts: Vec<Part>,
        page_progression: Direction,
        loader: PartLoadFn,
        navigation: Vec<DocNavigation>,
    ) -> Result<Self> {
        let title = title.into();
        let mut total = check_directory(&title, &parts)?;
        if navigation.len() > 10_000 {
            return Err(Error::limit("Navigation exceeds 10000 entries"));
        }
        for (i, n) in navigation.iter().enumerate() {
            if n.parent.is_some_and(|p| p >= i) || n.part.is_some_and(|p| p >= parts.len()) {
                return Err(Error::argument("Invalid navigation parent or part"));
            }
            for (field, max) in [
                (&n.label, 65_536),
                (&n.href, 2046),
                (&n.base, 2046),
                (&n.role, 256),
            ] {
                check_field(&mut total, field, max)?;
            }
        }
        let mut publication = Self::create(title, parts, page_progression, loader, None)?;
        publication.navigation_cache = Arc::new(Mutex::new(Some(Arc::new(navigation))));
        Ok(publication)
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
            txt_source: None,
            kf8_index: None,
            epub_index: None,
            loader: None,
            toc_cache: None,
            navigation_cache: Arc::new(Mutex::new(None)),
            overlays: Arc::default(),
            busy: Arc::new(AtomicBool::new(false)),
            locate_report: LocateReport::default(),
            missing_targets: Vec::new(),
        }
    }

    fn from_epub_index(index: Arc<EpubIndex>) -> Self {
        let doc = index.document();
        let mut parts = Vec::with_capacity(doc.chapters.len());
        let mut renditions = Vec::with_capacity(doc.chapters.len());
        for (i, ch) in doc.chapters.iter().enumerate() {
            parts.push(Part {
                id: ch.id.clone(),
                path: ch.path.clone(),
                linear: ch.in_spine && ch.linear,
            });
            renditions.push(doc.rendition(i).map_or_else(PartRendition::default, |r| {
                PartRendition {
                    fixed: r.fixed,
                    spread: r.spread,
                    viewport_width: r.viewport_width,
                    viewport_height: r.viewport_height,
                }
            }));
        }
        let overlays = (0..doc.chapters.len()).map(|_| OnceLock::new()).collect();
        Self {
            title: doc.title().to_owned(),
            page_progression: doc.page_progression(),
            parts,
            renditions,
            source_doc: None,
            txt_source: None,
            kf8_index: None,
            epub_index: Some(index),
            loader: None,
            toc_cache: None,
            navigation_cache: Arc::new(Mutex::new(None)),
            overlays,
            busy: Arc::new(AtomicBool::new(false)),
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
        if format == Format::Epub {
            let source = FileSource::open_with_limit(p, Limits::MAX_INPUT)?;
            return Self::open_source_with_passphrase(Arc::new(source), passphrase);
        }
        if format == Format::Mobi || format == Format::Txt {
            return Self::open_format_source(format, Arc::new(FileSource::open(p)?), None);
        }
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
        if format == Format::Epub {
            let index = EpubIndex::open_memory(data, passphrase)?;
            return Ok(Self::from_epub_index(Arc::new(index)));
        }
        if format == Format::Mobi || format == Format::Txt {
            if data.len() as u64 > Limits::MAX_INPUT {
                return Err(Error::limit("Input exceeds size limit"));
            }
            return Self::open_format_source(
                format,
                Arc::new(exreader_core::source::MemorySource::copy_from_slice(data)),
                None,
            );
        }
        let doc = exreader_formats::open_memory_with_passphrase(format, data, passphrase)?;
        Ok(Self::from_document(Arc::new(doc)))
    }

    /// Open an immutable source of a known format. KF8 retains record offsets
    /// and the source. Classic MOBI has no KF8 section index.
    pub fn open_format_source(
        format: Format,
        source: Arc<dyn ByteSource>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        if format == Format::Epub {
            let publication = Self::open_source(source)?;
            check_cancelled(control)?;
            return Ok(publication);
        }
        if format == Format::Txt {
            if source.size() == 0 {
                return Err(Error::argument("Invalid document bytes"));
            }
            let mut directory = Document::new_empty(Format::Txt);
            let document = directory.push_node(None, None, NodeKind::Document, None, None)?;
            let root =
                directory.push_node(Some(document), Some(0), NodeKind::Chapter, None, None)?;
            directory.chapters.push(exreader_core::document::Chapter {
                id: String::new(),
                path: String::new(),
                root,
                resource: None,
                in_spine: true,
                linear: true,
            });
            let mut publication = Self::from_document(Arc::new(directory));
            publication.txt_source = Some(source);
            return Ok(publication);
        }
        if format == Format::Mobi
            && let Some(index) = Kf8Index::open(Arc::clone(&source), control)?
        {
            let mut publication = Self::from_document(index.document());
            publication.kf8_index = Some(Arc::new(index));
            return Ok(publication);
        }
        let data = exreader_core::source::read_all_limited(&*source, Limits::MAX_INPUT, control)?;
        let doc = exreader_formats::open_memory(format, &data)?;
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
        let index = EpubIndex::open_source(source, passphrase)?;
        Ok(Self::from_epub_index(Arc::new(index)))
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
            self.toc_cache = self.toc_entries(None).ok();
        }
        self.toc_cache.as_deref().unwrap_or(&[])
    }

    /// Fallible TOC computation that preserves authored navigation errors and
    /// cooperative cancellation.
    pub fn try_toc(&self, control: Option<&Control<'_>>) -> Result<Vec<TocEntry>> {
        check_cancelled(control)?;
        if let Some(cached) = &self.toc_cache {
            return Ok(cached.clone());
        }
        self.toc_entries(control)
    }

    fn toc_entries(&self, control: Option<&Control<'_>>) -> Result<Vec<TocEntry>> {
        let nav = self.navigation(control)?;
        let mut toc = if let Some(index) = &self.epub_index {
            index.document().toc_with_navigation(&nav)
        } else if let Some(doc) = &self.source_doc {
            doc.toc_with_navigation(&nav)
        } else {
            let mut directory = Document::new_empty(Format::Custom);
            directory.chapters = self
                .parts
                .iter()
                .map(|part| exreader_core::document::Chapter {
                    id: part.id.clone(),
                    path: part.path.clone(),
                    resource: None,
                    in_spine: true,
                    linear: part.linear,
                    root: 0,
                })
                .collect();
            directory.toc_with_navigation(&nav)
        };
        if toc.is_empty()
            && (self.epub_index.is_some() || self.txt_source.is_some() || self.kf8_index.is_some())
        {
            for (part, _) in self
                .parts
                .iter()
                .enumerate()
                .filter(|(_, info)| info.linear)
            {
                let doc = self.load_with_control(part, control)?;
                for mut entry in doc.toc_with_navigation(&[]) {
                    entry.target.part = Some(part);
                    toc.push(entry);
                    if toc.len() > 10_000 {
                        return Err(Error::limit("Recovered TOC exceeds 10000 entries"));
                    }
                }
            }
        }
        Ok(toc)
    }

    /// Return lazily parsed navigation entries (`exr_publication_navigation`).
    ///
    /// The returned `Arc` is stable across repeated calls. Failures are not
    /// cached, and reentrant calls during source/package callbacks fail with
    /// `Status::Argument`.
    pub fn navigation(&self, control: Option<&Control<'_>>) -> Result<Arc<Vec<DocNavigation>>> {
        check_cancelled(control)?;
        if let Ok(cache) = self.navigation_cache.lock()
            && let Some(entries) = cache.as_ref()
        {
            return Ok(Arc::clone(entries));
        }
        if self.busy.swap(true, Ordering::AcqRel) {
            return Err(Error::argument("Invalid or reentrant navigation request"));
        }
        let _guard = BusyGuard(&self.busy);
        let entries = if let Some(index) = &self.epub_index {
            index.navigation(control)?
        } else if let Some(doc) = &self.source_doc {
            if let Some(message) = &doc.navigation_error {
                return Err(Error::format(message.clone()));
            }
            doc.navigation().to_vec()
        } else {
            Vec::new()
        };
        let entries = Arc::new(entries);
        if let Ok(mut cache) = self.navigation_cache.lock() {
            *cache = Some(Arc::clone(&entries));
        }
        Ok(entries)
    }

    /// Reading-order part before which synthetic TOC pages belong (`exr_publication_toc_insert_before`).
    pub fn toc_insert_before(&self) -> Option<usize> {
        self.try_toc_insert_before(None).ok().flatten()
    }

    /// Fallible form of [`Self::toc_insert_before`] that recognizes a leading
    /// cover part by name or by containing only image content.
    pub fn try_toc_insert_before(&self, control: Option<&Control<'_>>) -> Result<Option<usize>> {
        check_cancelled(control)?;
        let Some(first) = self.parts.iter().position(|p| p.linear) else {
            return Ok(None);
        };
        let next_linear =
            |from: usize| ((from + 1)..self.parts.len()).find(|&i| self.parts[i].linear);
        if is_cover_name(&self.parts[first].id) || is_cover_name(&self.parts[first].path) {
            return Ok(next_linear(first));
        }
        let doc = self.load_with_control(first, control)?;
        if is_image_only_cover(&doc) {
            return Ok(next_linear(first));
        }
        Ok(Some(first))
    }

    /// Load one part as an independent [`Document`] (`exr_publication_load`).
    pub fn load(&self, part: usize) -> Result<Arc<Document>> {
        self.load_with_control(part, None)
    }

    /// Load one part with cooperative cancellation for bounded source reads.
    pub fn load_with_control(
        &self,
        part: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Arc<Document>> {
        if part >= self.parts.len() {
            return Err(Error::argument("Part index out of range"));
        }
        check_cancelled(control)?;
        let _guard = self.enter_callback()?;
        if let Some(ref loader) = self.loader {
            let doc = loader(part)?;
            check_cancelled(control)?;
            return Ok(doc);
        }
        if let Some(source) = &self.txt_source {
            let data =
                exreader_core::source::read_all_limited(&**source, Limits::MAX_INPUT, control)?;
            return Ok(Arc::new(exreader_formats::parse_txt(&data)?));
        }
        if let Some(index) = &self.kf8_index {
            return Ok(Arc::new(index.load_part(part, control)?));
        }
        if let Some(index) = &self.epub_index {
            return Ok(Arc::new(index.load_part(part, control)?));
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

    /// Create a full package CFI from a snapshot belonging to this spine part.
    pub fn cfi_create(
        &self,
        part: usize,
        doc: &Document,
        point: CfiPoint,
        context_scalars: usize,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        let index = self
            .epub_index
            .as_deref()
            .ok_or_else(|| Error::unsupported("An indexed EPUB is required"))?;
        chapter::full_cfi(index, part, doc, point, context_scalars, control)
    }

    /// Resolve an internal href against `base` (`exr_publication_resolve_href`).
    pub fn resolve_href(&self, base: &str, href: &str) -> Result<Target> {
        if href.contains("://") || href.starts_with("mailto:") || href.starts_with("javascript:") {
            return Err(Error::argument("External URI rejected"));
        }
        let (path_part, raw_frag) = match href.split_once('#') {
            Some((p, f)) => (p, f),
            None => (href, ""),
        };
        let frag = if raw_frag.is_empty() {
            String::new()
        } else {
            uri_decode(raw_frag).ok_or_else(|| Error::argument("URI is external or invalid"))?
        };
        let resolved = if path_part.is_empty() {
            resolve_path(base, "").ok_or_else(|| Error::argument("URI is external or invalid"))?
        } else {
            resolve_path(base, path_part)
                .ok_or_else(|| Error::argument("URI is external or invalid"))?
        };
        let mut part = None;
        for pass in 0..2 {
            let mut matches = 0usize;
            let mut found = None;
            for (i, p) in self.parts.iter().enumerate() {
                let hit = if pass == 0 {
                    p.path == resolved
                } else {
                    link_case_equal(&p.path, &resolved)
                };
                if hit {
                    found = Some(i);
                    matches += 1;
                }
            }
            if matches > 0 {
                if matches == 1 {
                    part = found;
                }
                break;
            }
        }
        Ok(Target {
            part,
            fragment: frag,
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
        let doc = self.load(part)?;
        if let Some(off) = target.offset
            && target.fragment.is_empty()
        {
            let bytes = doc.text().as_bytes();
            if off > bytes.len() || (off < bytes.len() && (bytes[off] & 0xc0) == 0x80) {
                return Err(Error::argument("Target offset is outside UTF-8 text"));
            }
            self.locate_report.resolved_exact += 1;
            return Ok(off);
        }
        if target.fragment.starts_with("epubcfi(")
            && target.fragment.contains('!')
            && let Some(index) = &self.epub_index
        {
            let prefix = index.cfi_prefix(part, None)?;
            let path = target
                .fragment
                .strip_prefix(&prefix)
                .and_then(|s| s.strip_suffix(')'))
                .ok_or_else(|| Error::argument("CFI belongs to another spine item"))?;
            let point = doc.cfi_path_resolve(0, path, None)?;
            let offset = doc.cfi_point_offset(0, point, None)?;
            self.locate_report.resolved_exact += 1;
            return Ok(offset);
        }
        let location = if doc.chapters().len() == 1 {
            doc.locate(&target.fragment)?
        } else {
            doc.locate_in_chapter(0, &target.fragment)?
        };
        match location.state {
            LinkState::Found => {
                self.locate_report.resolved_exact += 1;
                Ok(location.offset.unwrap_or(0))
            }
            LinkState::AnchorMissing => {
                self.locate_report.missing_anchor += 1;
                self.locate_report.resolved_part_start += 1;
                self.record_missing(target.clone());
                Ok(location.offset.unwrap_or(0))
            }
            LinkState::PartMissing => Err(Error::format("Target part missing")),
        }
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
            let doc = self.load_with_control(p, control)?;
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
        if start > end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return Err(Error::argument("Range must use UTF-8 boundaries"));
        }
        let (s, e) = (start, end);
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
        if let Some(cache) = self.overlays.get(part) {
            if cache.get().is_none() {
                self.load_media_overlay(part, None).ok()?;
            }
            return cache.get()?.as_ref();
        }
        self.source_doc
            .as_deref()
            .and_then(|d| d.media_overlays().iter().find(|o| o.chapter == part))
    }

    /// Parse or retrieve the checked media overlay for one part.
    ///
    /// Returns `Ok(None)` when the part declares no overlay. A declared but
    /// missing/malformed SMIL file produces a readable `Status::Format` error.
    pub fn load_media_overlay(
        &self,
        part: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<MediaOverlay>> {
        if part >= self.parts.len() {
            return Err(Error::argument("Part is outside the publication"));
        }
        check_cancelled(control)?;
        if let Some(index) = &self.epub_index {
            let cache = &self.overlays[part];
            if let Some(value) = cache.get() {
                return Ok(value.clone());
            }
            let _guard = self.enter_callback()?;
            let overlay = index.media_overlay(part, control)?;
            check_cancelled(control)?;
            let _ = cache.set(overlay.clone());
            return Ok(overlay);
        }
        if let Some(doc) = &self.source_doc {
            if doc.format != Format::Epub {
                return Err(Error::unsupported(
                    "Media overlays require an EPUB publication",
                ));
            }
            if let Some(message) = &doc.media_overlay_error {
                return Err(Error::format(message.clone()));
            }
            return Ok(doc
                .media_overlays()
                .iter()
                .find(|o| o.chapter == part)
                .cloned());
        }
        Err(Error::unsupported(
            "Media overlays require a built-in EPUB publication",
        ))
    }

    /// Extract footnotes and references across the publication (`exr_publication_footnotes`).
    pub fn footnotes(&self) -> (Vec<Footnote>, Vec<FootnoteReference>) {
        self.try_footnotes(None).unwrap_or_default()
    }

    /// Scan each part separately and resolve references after the final part.
    pub fn try_footnotes(
        &self,
        control: Option<&Control<'_>>,
    ) -> Result<(Vec<Footnote>, Vec<FootnoteReference>)> {
        let mut notes = Vec::new();
        let mut by_id = HashMap::new();
        let mut links = Vec::new();
        for (part, info) in self.parts.iter().enumerate() {
            let doc = self.load_with_control(part, control)?;
            for (idx, node) in doc.nodes().iter().enumerate() {
                if idx % 256 == 0 {
                    check_cancelled(control)?;
                }
                let (start, end) = (node.start.unwrap_or(0), node.end.unwrap_or(0));
                if node.kind == NodeKind::Note
                    && let Some(id) = node.attribute("id")
                {
                    by_id.entry((part, id.to_string())).or_insert(notes.len());
                    notes.push(Footnote {
                        id: id.to_string(),
                        label: idx.to_string(),
                        target_part: part,
                        target_offset: start,
                        text: doc.text().get(start..end).unwrap_or_default().to_string(),
                    });
                }
                if node.kind == NodeKind::Link
                    && let Some(href) = node.attribute("href")
                    && href.contains('#')
                    && let Ok(target) = self.resolve_href(&info.path, href)
                    && let Some(dest) = target.part
                {
                    links.push((part, start, end, (dest, target.fragment)));
                }
            }
        }
        let refs = links
            .into_iter()
            .filter_map(|(part, start, end, dest)| {
                Some(FootnoteReference {
                    part,
                    start,
                    end,
                    footnote: *by_id.get(&dest)?,
                })
            })
            .collect();
        Ok((notes, refs))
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

fn is_cover_name(value: &str) -> bool {
    let base = value.rsplit('/').next().unwrap_or(value);
    let lower = base.to_ascii_lowercase();
    lower.contains("cover")
        || base.contains("表紙")
        || base.contains("表纸")
        || base.contains("封面")
}

fn is_image_only_cover(doc: &Document) -> bool {
    let has_image = doc.nodes().iter().any(|n| n.kind == NodeKind::Image);
    has_image
        && doc
            .text()
            .bytes()
            .all(|b| matches!(b, b' ' | b'\n' | b'\t' | b'\r'))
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
            workspace_budget: 64 * 1024 * 1024,
            window_bytes: 4 * 1024 * 1024,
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

/// Input accepted by [`Pager::create_txt`]. Implemented for `Arc<dyn ByteSource>`
/// and for shared references to cloneable [`ByteSource`] implementations.
pub trait TxtSourceInput {
    /// Convert this input into a shared immutable source retained by the pager.
    fn into_shared_byte_source(self) -> Arc<dyn ByteSource>;
}

impl TxtSourceInput for Arc<dyn ByteSource> {
    fn into_shared_byte_source(self) -> Arc<dyn ByteSource> {
        self
    }
}

impl<S: ByteSource + 'static> TxtSourceInput for Arc<S> {
    fn into_shared_byte_source(self) -> Arc<dyn ByteSource> {
        self
    }
}

impl<S: ByteSource + Clone + 'static> TxtSourceInput for &S {
    fn into_shared_byte_source(self) -> Arc<dyn ByteSource> {
        Arc::new(self.clone())
    }
}

struct TxtPoint {
    paragraph: usize,
    checkpoint: TxtCheckpoint,
}

struct TxtIndex {
    source: Arc<dyn ByteSource>,
    paragraph_count: usize,
    extent: usize,
    points: Vec<TxtPoint>,
    scan_peak: usize,
}

impl TxtIndex {
    fn scan(source: Arc<dyn ByteSource>, control: Option<&Control<'_>>) -> Result<Self> {
        let size = source.size();
        if size == 0 {
            return Err(Error::argument("Invalid document bytes"));
        }
        let mut cursor = TxtCursor::from_shared(Arc::clone(&source), control)?;
        let mut points = Vec::new();
        let mut stride = 1usize;
        let mut count = 0usize;
        let mut extent = 0usize;
        loop {
            let before = cursor.checkpoint()?;
            let Some((offset, text)) = cursor.next_paragraph(control)? else {
                break;
            };
            let end = offset
                .checked_add(text.len() as u64)
                .ok_or_else(|| Error::limit("TXT projection extent overflow"))?;
            extent = usize::try_from(end)
                .map_err(|_| Error::limit("TXT projection exceeds addressable memory"))?;
            if count > (usize::MAX - 4) / 2 {
                return Err(Error::limit("TXT paragraph count overflow"));
            }
            if count.is_multiple_of(stride) {
                if points.len() == 256 {
                    points = points.into_iter().step_by(2).collect();
                    stride = stride
                        .checked_mul(2)
                        .ok_or_else(|| Error::limit("TXT checkpoint stride overflow"))?;
                }
                if count.is_multiple_of(stride) {
                    points.push(TxtPoint {
                        paragraph: count,
                        checkpoint: before,
                    });
                }
            }
            count += 1;
        }
        if count == 0 {
            return Err(Error::format("Document has no supported text content"));
        }
        Ok(Self {
            source,
            paragraph_count: count,
            scan_peak: cursor.peak_bytes(),
            extent,
            points,
        })
    }

    fn locate_point(&self, paragraph: usize) -> Result<TxtPoint> {
        let point = self
            .points
            .iter()
            .rev()
            .find(|p| p.paragraph <= paragraph)
            .ok_or_else(|| Error::format("Missing TXT paragraph checkpoint"))?;
        Ok(TxtPoint {
            paragraph: point.paragraph,
            checkpoint: point.checkpoint,
        })
    }
}

struct TxtCacheEntry {
    paragraph: usize,
    offset: usize,
    text: String,
}

struct TxtFlowSource {
    index: Arc<TxtIndex>,
    styles: StyleSheet,
    cache: RefCell<Option<TxtCacheEntry>>,
    cursor: RefCell<TxtCursor<'static>>,
    next_paragraph: Cell<Option<usize>>,
    windows: Cell<usize>,
    peak: Cell<usize>,
    error: RefCell<Option<Error>>,
}

impl TxtFlowSource {
    fn new(
        index: Arc<TxtIndex>,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let mut sample = Document::new_empty(Format::Txt);
        sample.add_block("sample", 0)?;
        sample.finish_projection()?;
        let styles = StyleSheet::compute(
            &sample,
            config.page.font_size,
            config.page.line_height,
            config.page.paragraph_spacing,
            config.direction,
            config.document_css,
            config.user_css.as_deref(),
            control,
        )?;
        Ok(Self {
            cursor: RefCell::new(TxtCursor::from_shared(Arc::clone(&index.source), control)?),
            next_paragraph: Cell::new(Some(0)),
            windows: Cell::new(0),
            peak: Cell::new(index.scan_peak),
            index,
            styles,
            cache: RefCell::new(None),
            error: RefCell::new(None),
        })
    }

    fn fail(&self, err: Error) -> Error {
        let mut slot = self.error.borrow_mut();
        if slot.is_none() {
            *slot = Some(err.clone());
        }
        err
    }

    fn ensure(&self, paragraph: usize, control: Option<&Control<'_>>) -> Result<usize> {
        if let Some(cache) = self.cache.borrow().as_ref()
            && cache.paragraph == paragraph
        {
            return Ok(cache.offset);
        }
        if paragraph >= self.index.paragraph_count {
            return Err(self.fail(Error::format("Invalid TXT paragraph")));
        }
        let point = self
            .index
            .locate_point(paragraph)
            .map_err(|e| self.fail(e))?;
        let mut cursor = self.cursor.borrow_mut();
        let mut current = match self.next_paragraph.take() {
            Some(next) if (point.paragraph..=paragraph).contains(&next) => next,
            _ => {
                cursor.restore(point.checkpoint).map_err(|e| self.fail(e))?;
                point.paragraph
            }
        };
        self.cache.borrow_mut().take();
        loop {
            let Some((offset, text)) = cursor.next_paragraph(control).map_err(|e| self.fail(e))?
            else {
                return Err(self.fail(Error::format("TXT source changed")));
            };
            if current == paragraph {
                let offset = usize::try_from(offset).map_err(|_| {
                    self.fail(Error::format("TXT projection offset is not addressable"))
                })?;
                self.windows.set(self.windows.get() + 1);
                self.peak.set(self.peak.get().max(cursor.peak_bytes()));
                self.next_paragraph.set(Some(paragraph + 1));
                *self.cache.borrow_mut() = Some(TxtCacheEntry {
                    paragraph,
                    offset,
                    text,
                });
                return Ok(offset);
            }
            current += 1;
        }
    }

    fn paragraph_index(node: usize) -> usize {
        (node - 2) / 2
    }

    fn paragraph_text(&self, node: usize, control: Option<&Control<'_>>) -> String {
        if node < 2 {
            return String::new();
        }
        let paragraph = Self::paragraph_index(node);
        if self.ensure(paragraph, control).is_err() {
            return String::new();
        }
        self.cache
            .borrow()
            .as_ref()
            .filter(|c| c.paragraph == paragraph)
            .map(|c| c.text.clone())
            .unwrap_or_default()
    }
}

impl FlowSource for TxtFlowSource {
    fn node_count(&self) -> usize {
        2 + 2 * self.index.paragraph_count
    }

    fn text_len(&self) -> usize {
        self.index.extent
    }

    fn kind(&self, node: usize) -> NodeKind {
        match node {
            0 => NodeKind::Document,
            1 => NodeKind::Chapter,
            n if n >= 2 && (n - 2).is_multiple_of(2) => NodeKind::Paragraph,
            _ => NodeKind::Text,
        }
    }

    fn parent(&self, node: usize) -> Option<usize> {
        match node {
            0 | 1 => (node == 1).then_some(0),
            n if (n - 2).is_multiple_of(2) => Some(1),
            n => Some(n - 1),
        }
    }

    fn first_child(&self, node: usize) -> Option<usize> {
        match node {
            0 => Some(1),
            1 => Some(2),
            n if n >= 2 && (n - 2).is_multiple_of(2) => Some(n + 1),
            _ => None,
        }
    }

    fn next_sibling(&self, node: usize) -> Option<usize> {
        if node < 2 || !(node - 2).is_multiple_of(2) {
            return None;
        }
        let paragraph = Self::paragraph_index(node);
        (paragraph + 1 < self.index.paragraph_count).then_some(node + 2)
    }

    fn chapter_of(&self, node: usize) -> Option<usize> {
        (node >= 1).then_some(0)
    }

    fn start(&self, node: usize) -> Option<usize> {
        if node < 2 {
            return Some(0);
        }
        let paragraph = Self::paragraph_index(node);
        self.ensure(paragraph, None).ok()
    }

    fn end(&self, node: usize) -> Option<usize> {
        if node < 2 {
            return Some(self.index.extent);
        }
        let paragraph = Self::paragraph_index(node);
        let offset = self.ensure(paragraph, None).ok()?;
        let len = self
            .cache
            .borrow()
            .as_ref()
            .filter(|c| c.paragraph == paragraph)
            .map_or(0, |c| c.text.len());
        Some(offset + len)
    }

    fn name(&self, node: usize) -> Option<String> {
        (node >= 2 && (node - 2).is_multiple_of(2)).then(|| "p".to_owned())
    }

    fn attr(&self, node: usize, name: &str) -> Option<String> {
        let _ = (node, name);
        None
    }

    fn raw_text(&self, node: usize) -> Option<String> {
        (node >= 2 && !(node - 2).is_multiple_of(2)).then(|| self.paragraph_text(node, None))
    }

    fn text_slice_controlled(
        &self,
        node: usize,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> String {
        if start > end {
            return String::new();
        }
        let cached = {
            let cache = self.cache.borrow();
            cache.as_ref().and_then(|c| {
                let rel_start = start.checked_sub(c.offset)?;
                let rel_end = end.checked_sub(c.offset)?;
                (rel_end <= c.text.len() && c.text.is_char_boundary(rel_start))
                    .then(|| c.text[rel_start..c.text.floor_char_boundary(rel_end)].to_owned())
            })
        };
        if let Some(text) = cached {
            return text;
        }
        if self.ensure(Self::paragraph_index(node), control).is_err() {
            return String::new();
        }
        let cache = self.cache.borrow();
        let Some(entry) = cache.as_ref() else {
            return String::new();
        };
        if let Some(s) = start
            .checked_sub(entry.offset)
            .zip(end.checked_sub(entry.offset))
            .and_then(|(a, b)| entry.text.get(a..b))
        {
            return s.to_owned();
        }
        self.fail(Error::format("TXT projection changed during replay"));
        String::new()
    }

    fn style(&self, node: usize) -> &crate::css::ComputedStyle {
        let mapped = match node {
            0 => 0,
            1 => 1,
            n if (n - 2).is_multiple_of(2) => 2,
            _ => 3,
        };
        self.styles.get(mapped)
    }

    fn spine_chapters(&self) -> Vec<(usize, usize)> {
        vec![(0, 1)]
    }

    fn chapter_path(&self, chapter: usize) -> Option<String> {
        (chapter == 0).then(String::new)
    }

    fn resource_by_path(&self, path: &str) -> Option<usize> {
        let _ = path;
        None
    }

    fn prepare_node(&self, node: usize, control: Option<&Control<'_>>) -> Result<()> {
        if node < 2 {
            return Ok(());
        }
        if node >= self.node_count() {
            return Err(self.fail(Error::format("Invalid TXT node")));
        }
        let paragraph = Self::paragraph_index(node);
        self.ensure(paragraph, control).map(|_| ())
    }

    fn text_memory(&self) -> (usize, usize, usize) {
        let live = self.cursor.borrow().buffered_bytes()
            + self
                .cache
                .borrow()
                .as_ref()
                .map_or(0, |e| e.text.capacity());
        (
            live + self.styles.memory_size(),
            self.peak.get() + self.styles.memory_size(),
            self.windows.get(),
        )
    }

    fn take_error(&self) -> Option<Error> {
        self.error.borrow_mut().take()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PagingMode {
    Fresh,
    Sequential,
    Cached,
}

/// Resumable single-page pager with optional LRU cache and replay checkpoints (`exr_pager`).
pub struct Pager {
    doc: Arc<Document>,
    chapter: Option<Rc<ChapterReader>>,
    flow: FlowBuilder<'static>,
    initial: FlowCheckpoint,
    position_offset: usize,
    flow_eof: bool,
    txt: Option<Arc<TxtIndex>>,
    mode: PagingMode,
    cache_cap: usize,
    cache_budget: usize,
    cache: Vec<(usize, Layout)>,
    cache_stats: PagerCacheStats,
    stats: PagerStats,
    checkpoint_cap: usize,
    checkpoint_budget: usize,
    checkpoint_interval: usize,
    checkpoints: Vec<(usize, FlowCheckpoint, usize)>,
    chapter_stats: ChapterStats,
}

impl std::fmt::Debug for Pager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pager")
            .field("mode", &self.mode)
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
        let flow = FlowBuilder::from_document_stream(Arc::clone(&doc), font, config, None)?;
        let initial = flow.checkpoint();
        let node_count = doc.nodes().len();
        let proj_bytes = doc.text().len();
        Ok(Self {
            doc,
            chapter: None,
            flow,
            initial,
            position_offset: 0,
            flow_eof: false,
            txt: None,
            mode: PagingMode::Fresh,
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
                index_bytes: 0,
                parse_workspace_bytes: 0,
                peak_parse_workspace_bytes: 0,
                node_count,
                projection_bytes: proj_bytes,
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
        Self::create_publication_chapter_with_control(
            publication,
            part,
            font,
            config,
            options,
            None,
        )
    }

    /// Index and cascade one publication part with cooperative cancellation.
    pub fn create_publication_chapter_with_control(
        publication: &Publication,
        part: usize,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        options: Option<ChapterOptions>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        validate_config(config)?;
        check_cancelled(control)?;
        let options = options.unwrap_or_default();
        if !(1024 * 1024..=Limits::MAX_INPUT as usize).contains(&options.workspace_budget)
            || !(1..=32 * 1024 * 1024).contains(&options.window_bytes)
        {
            return Err(Error::argument(
                "Invalid chapter workspace or window budget",
            ));
        }
        if part >= publication.parts.len() {
            return Err(Error::argument("Invalid chapter index"));
        }
        if let Some(source) = &publication.txt_source {
            return Self::create_txt_with_control(Arc::clone(source), font, config, control);
        }
        if let Some(epub) = &publication.epub_index {
            let _guard = publication.enter_callback()?;
            let (chapter, flow) =
                ChapterReader::open(Arc::clone(epub), part, font, config, options, control)?;
            let initial = flow.checkpoint();
            let stats = chapter.stats();
            return Ok(Self {
                doc: Arc::new(Document::new_empty(Format::Epub)),
                chapter: Some(chapter),
                flow,
                initial,
                position_offset: 0,
                flow_eof: false,
                txt: None,
                mode: PagingMode::Fresh,
                cache_cap: 1,
                cache_budget: 0,
                cache: Vec::new(),
                cache_stats: PagerCacheStats::default(),
                stats: PagerStats::default(),
                checkpoint_cap: 4,
                checkpoint_budget: 2 * 1024 * 1024,
                checkpoint_interval: 16,
                checkpoints: Vec::new(),
                chapter_stats: stats,
            });
        }
        let doc = publication.load_with_control(part, control)?;
        let snapshot = doc.memory_size();
        if snapshot > options.workspace_budget {
            return Err(Error::limit("Snapshot exceeds workspace"));
        }
        let mut pager = Self::create(doc, font, config)?;
        pager.chapter_stats.explicit_snapshot_bytes = snapshot;
        Ok(pager)
    }

    /// Create a plain-text streaming pager over a seekable [`ByteSource`] (`exr_txt_pager_create`).
    pub fn create_txt<S: TxtSourceInput>(
        source: S,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
    ) -> Result<Self> {
        Self::create_txt_with_control(source, font, config, None)
    }

    /// Stream and validate the TXT source with cancellation between short reads.
    pub fn create_txt_with_control<S: TxtSourceInput>(
        source: S,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        validate_config(config)?;
        check_cancelled(control)?;
        if config
            .user_css
            .as_deref()
            .is_some_and(|css| !css.is_empty())
        {
            return Err(Error::unsupported("TXT pager does not support user CSS"));
        }
        let shared = source.into_shared_byte_source();
        let index = Arc::new(TxtIndex::scan(Arc::clone(&shared), control)?);
        let flow_source = TxtFlowSource::new(Arc::clone(&index), config, control)?;
        let flow = FlowBuilder::from_stream_source(
            Box::new(flow_source),
            font,
            config.clone(),
            Arc::new(Vec::new()),
            WritingMode::HorizontalTb,
        );
        let initial = flow.checkpoint();
        let node_count = 2 + 2 * index.paragraph_count;
        let book_bytes = usize::try_from(shared.size()).unwrap_or(usize::MAX);
        Ok(Self {
            doc: Arc::new(Document::new_empty(Format::Txt)),
            chapter: None,
            flow,
            initial,
            position_offset: 0,
            flow_eof: false,
            txt: Some(Arc::clone(&index)),
            mode: PagingMode::Fresh,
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
                book_bytes,
                index_bytes: size_of::<TxtIndex>()
                    + index.points.capacity() * size_of::<TxtPoint>(),
                parse_workspace_bytes: 0,
                peak_parse_workspace_bytes: 0,
                node_count,
                projection_bytes: index.extent,
                ..ChapterStats::default()
            },
        })
    }

    /// Set or replace the hyphenator before traversal (`exr_pager_set_hyphenator`).
    pub fn set_hyphenator(&mut self, hyphenator: Option<Arc<Hyphenator>>) -> Result<()> {
        if self.mode != PagingMode::Fresh {
            return Err(Error::argument("Set hyphenation before requesting pages"));
        }
        self.flow.set_stream_hyphenator(hyphenator);
        Ok(())
    }

    /// Configure LRU page cache capacity and byte budget (`exr_pager_set_cache`).
    pub fn set_cache(&mut self, capacity: usize, byte_budget: usize) -> Result<()> {
        if !(1..=64).contains(&capacity) || self.mode == PagingMode::Sequential {
            return Err(Error::argument(
                "Cache requires capacity 1..64 and a non-sequential pager",
            ));
        }
        self.mode = PagingMode::Cached;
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
        self.stats.checkpoint_count = 0;
        self.stats.checkpoint_bytes = 0;
        self.chapter_stats.checkpoint_bytes = 0;
        Ok(())
    }

    /// Sequential mode: return the next single-page [`Layout`] or `None` at EOF (`exr_pager_next`).
    pub fn next(&mut self, control: Option<&Control<'_>>) -> Result<Option<Layout>> {
        if self.mode == PagingMode::Cached {
            return Err(Error::argument(
                "Cannot mix sequential and cached pagination",
            ));
        }
        self.mode = PagingMode::Sequential;
        if self.flow_eof {
            return Ok(None);
        }
        let Some(page) = self.flow.next_stream_page(control)? else {
            self.flow_eof = true;
            self.position_offset = self.chapter_stats.projection_bytes;
            return Ok(None);
        };
        self.update_txt_peak();
        self.cache_stats.requests += 1;
        self.cache_stats.misses += 1;
        self.stats.generated_pages += 1;
        self.position_offset = page.pages().last().map_or(0, |p| p.end);
        Ok(Some(page))
    }

    fn advance_flow(&mut self, control: Option<&Control<'_>>) -> Result<Option<Layout>> {
        let page = self.flow.next_stream_page(control)?;
        self.update_txt_peak();
        if page.is_some() {
            self.stats.generated_pages += 1;
        } else {
            self.flow_eof = true;
        }
        Ok(page)
    }

    fn update_txt_peak(&mut self) {
        if self.txt.is_some() {
            let (live, peak, _) = self.flow.text_memory();
            self.chapter_stats.peak_parse_workspace_bytes = self
                .chapter_stats
                .peak_parse_workspace_bytes
                .max(live.max(peak));
        }
    }

    fn maybe_save_checkpoint(&mut self, next_index: usize) {
        if self.checkpoint_cap == 0
            || self.flow_eof
            || next_index == 0
            || !next_index.is_multiple_of(self.checkpoint_interval)
            || self
                .checkpoints
                .iter()
                .any(|(key, _, _)| *key == next_index)
        {
            return;
        }
        let cp = self.flow.checkpoint();
        let bytes = FlowBuilder::checkpoint_memory(&cp) + 2 * size_of::<usize>();
        if bytes > self.checkpoint_budget {
            return;
        }
        let mut total: usize = self.checkpoints.iter().map(|(_, _, b)| *b).sum();
        while !self.checkpoints.is_empty()
            && (self.checkpoints.len() >= self.checkpoint_cap
                || total.saturating_add(bytes) > self.checkpoint_budget)
        {
            if let Some((_, _, evicted)) = self.checkpoints.pop() {
                total = total.saturating_sub(evicted);
            }
        }
        self.checkpoints.insert(0, (next_index, cp, bytes));
        self.stats.checkpoint_count = self.checkpoints.len();
        self.stats.checkpoint_bytes = total + bytes;
        self.chapter_stats.checkpoint_bytes = self.stats.checkpoint_bytes;
    }

    /// Random-access cached mode: borrow page `page` (`exr_pager_get`).
    pub fn get(&mut self, page: usize, control: Option<&Control<'_>>) -> Result<&Layout> {
        if self.mode == PagingMode::Sequential {
            return Err(Error::argument(
                "Cannot mix sequential and cached pagination",
            ));
        }
        self.mode = PagingMode::Cached;
        self.cache_stats.requests += 1;
        if let Some(pos) = self.cache.iter().position(|(p, _)| *p == page) {
            self.cache_stats.hits += 1;
            let entry = self.cache.remove(pos);
            self.cache.push(entry);
            return Ok(&self.cache.last().unwrap().1);
        }
        self.cache_stats.misses += 1;
        let current_next = self.flow.stream_position();
        let best = self
            .checkpoints
            .iter()
            .filter(|(key, _, _)| *key <= page)
            .max_by_key(|(key, _, _)| *key);
        if page < current_next || best.is_some_and(|(key, _, _)| *key > current_next) {
            if let Some((_, cp, _)) = best {
                self.flow.restore_checkpoint(cp.clone());
                self.flow_eof = false;
                self.stats.restored_checkpoints += 1;
            } else {
                self.flow.restore_checkpoint(self.initial.clone());
                self.flow_eof = false;
            }
        }
        let mut target: Option<Layout> = None;
        while self.flow.stream_position() <= page {
            if self.flow_eof {
                return Err(Error::argument("Page index out of range"));
            }
            let Some(candidate) = self.advance_flow(control)? else {
                return Err(Error::argument("Page index out of range"));
            };
            let next_index = self.flow.stream_position();
            self.maybe_save_checkpoint(next_index);
            if next_index - 1 == page {
                target = Some(candidate);
                break;
            }
        }
        let sliced = target.ok_or_else(|| Error::argument("Page index out of range"))?;
        let bytes = sliced.memory_size();
        if self.cache_budget > 0 && bytes > self.cache_budget {
            return Err(Error::limit("Page exceeds pager cache byte budget"));
        }
        while self.cache.len() >= self.cache_cap
            || (self.cache_budget > 0
                && self.cached_bytes() + bytes > self.cache_budget
                && !self.cache.is_empty())
        {
            self.cache.remove(0);
        }
        self.position_offset = sliced.pages().last().map_or(0, |p| p.end);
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
        if let Some(reader) = &self.chapter {
            return ChapterStats {
                page_cache_bytes: self.cached_bytes(),
                checkpoint_bytes: self.stats.checkpoint_bytes,
                ..reader.stats()
            };
        }
        let mut stats = self.chapter_stats;
        if self.txt.is_some() {
            let (live, peak, loads) = self.flow.text_memory();
            stats.windows_loaded = loads;
            stats.windows_evicted = loads.saturating_sub(1);
            stats.parse_workspace_bytes = live;
            stats.peak_parse_workspace_bytes = stats.peak_parse_workspace_bytes.max(peak).max(live);
        }
        stats
    }

    /// Progress UTF-8 source byte offset (`exr_pager_position`).
    pub fn position(&self) -> usize {
        self.position_offset
    }

    /// Total page count after laying out the chapter.
    pub fn total_pages(&mut self, control: Option<&Control<'_>>) -> Result<usize> {
        let mut count = 0usize;
        loop {
            match self.get(count, control).map(|_| ()) {
                Ok(()) => count += 1,
                Err(err)
                    if err.status == exreader_core::error::Status::Argument
                        && self.flow_eof
                        && self.mode == PagingMode::Cached =>
                {
                    break;
                }
                Err(err) => return Err(err),
            }
        }
        Ok(count)
    }

    /// Create a quoted CFI for a point inside this chapter (`exr_pager_cfi_create`).
    pub fn cfi_create(
        &self,
        point: CfiPoint,
        context_scalars: usize,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        if self.txt.is_some() {
            return Err(Error::unsupported("TXT pager does not provide CFI queries"));
        }
        if let Some(reader) = &self.chapter {
            return reader.cfi_create(point, context_scalars, control);
        }
        if context_scalars == 0 {
            self.doc.cfi_create(0, point, control)
        } else {
            self.doc
                .cfi_create_quoted(0, point, context_scalars, control)
        }
    }

    /// Resolve a CFI back to a chapter-local point (`exr_pager_cfi_resolve`).
    pub fn cfi_resolve(&self, cfi: &str, control: Option<&Control<'_>>) -> Result<CfiPoint> {
        if self.txt.is_some() {
            return Err(Error::unsupported("TXT pager does not provide CFI queries"));
        }
        if let Some(reader) = &self.chapter {
            return reader.cfi_resolve(cfi, control);
        }
        let (_, pt) = self.doc.cfi_resolve(cfi, control)?;
        Ok(pt)
    }

    /// Create a quote/context anchor (`exr_pager_anchor_create`).
    pub fn anchor_create(&self, start: usize, end: usize) -> Result<Anchor> {
        if self.txt.is_some() {
            return Err(Error::unsupported(
                "TXT pager does not provide anchor queries",
            ));
        }
        self.anchor_create_with_control(start, end, None)
    }

    /// Capture a normalized quote without disturbing page traversal.
    pub fn anchor_create_with_control(
        &self,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Anchor> {
        check_cancelled(control)?;
        if let Some(reader) = &self.chapter {
            return reader.anchor_create(start, end, control);
        }
        if self.txt.is_some() {
            return Err(Error::unsupported("Use TXT source anchor queries"));
        }
        Anchor::create(&self.doc, start, end)
    }

    /// Resolve an anchor (`exr_pager_anchor_resolve`).
    pub fn anchor_resolve(
        &self,
        anchor: &Anchor,
        control: Option<&Control<'_>>,
    ) -> Result<AnchorMatch> {
        if self.txt.is_some() {
            return Err(Error::unsupported(
                "TXT pager does not provide anchor queries",
            ));
        }
        if let Some(reader) = &self.chapter {
            return reader.anchor_resolve(anchor, control);
        }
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
        if let Some(index) = &self.txt {
            return read_txt_projected(index, start, end, &mut sink, control);
        }
        if let Some(reader) = &self.chapter {
            return reader.read(start, end, sink, control);
        }
        let text = self.doc.text();
        if start > end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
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

fn read_txt_projected(
    index: &TxtIndex,
    start: usize,
    end: usize,
    sink: &mut dyn FnMut(&str) -> Result<()>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if start > end || end > index.extent {
        return Err(Error::argument("Invalid read_text range"));
    }
    let mut cursor = TxtCursor::from_shared(Arc::clone(&index.source), control)?;
    if let Some(point) = index
        .points
        .iter()
        .rev()
        .find(|p| p.checkpoint.projection_offset <= start as u64)
    {
        cursor.restore(point.checkpoint)?;
    }
    let mut start_checked = start == 0;
    let mut end_checked = end == 0 || end == index.extent;
    let mut emit_segment = |segment: &str,
                            seg_offset: usize,
                            start_checked: &mut bool,
                            end_checked: &mut bool|
     -> Result<()> {
        let seg_end = seg_offset
            .checked_add(segment.len())
            .ok_or_else(|| Error::argument("TXT text offset overflow"))?;
        if start >= seg_offset && start <= seg_end && !segment.is_char_boundary(start - seg_offset)
        {
            return Err(Error::argument(
                "Text selection must use chapter UTF-8 boundaries",
            ));
        }
        if start >= seg_offset && start <= seg_end {
            *start_checked = true;
        }
        if end >= seg_offset && end <= seg_end && !segment.is_char_boundary(end - seg_offset) {
            return Err(Error::argument(
                "Text selection must use chapter UTF-8 boundaries",
            ));
        }
        if end >= seg_offset && end <= seg_end {
            *end_checked = true;
        }
        let lo = start.max(seg_offset);
        let hi = end.min(seg_end);
        if lo >= hi {
            return Ok(());
        }
        let mut at = lo - seg_offset;
        let limit = hi - seg_offset;
        while at < limit {
            check_cancelled(control)?;
            let mut next = (at + 32_768).min(limit);
            while next > at && !segment.is_char_boundary(next) {
                next -= 1;
            }
            if next == at {
                next = at + 1;
                while next < limit && !segment.is_char_boundary(next) {
                    next += 1;
                }
            }
            sink(&segment[at..next])?;
            at = next;
        }
        Ok(())
    };
    loop {
        check_cancelled(control)?;
        let Some((offset, text)) = cursor.next_paragraph(control)? else {
            break;
        };
        let offset =
            usize::try_from(offset).map_err(|_| Error::limit("TXT offset is not addressable"))?;
        if offset > 0 {
            emit_segment("\n", offset - 1, &mut start_checked, &mut end_checked)?;
        }
        emit_segment(&text, offset, &mut start_checked, &mut end_checked)?;
        if offset + text.len() >= end {
            break;
        }
    }
    if !start_checked || !end_checked {
        return Err(Error::argument(
            "Text selection must use chapter UTF-8 boundaries",
        ));
    }
    Ok(())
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
        check_cancelled(control)?;
        if let Some(pos) = self.entries.iter().position(|e| e.part == part) {
            let entry = self.entries.remove(pos).unwrap();
            self.entries.push_back(entry);
            let last = self.entries.back().unwrap();
            return Ok((&last.doc, &last.layout));
        }
        let doc = self.publication.load_with_control(part, control)?;
        let layout = Layout::create_ex(&doc, self.font.clone(), &self.config, control)?;
        let bytes = layout.memory_size().saturating_add(doc.memory_size());
        if self.budget_bytes > 0 && bytes > self.budget_bytes {
            return Err(Error::limit(
                "Part document and layout exceed session budget",
            ));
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
        if let Ok(shaped) = f.shape_for_layout(0, text, &opts, false) {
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
