// SPDX-License-Identifier: MIT

//! Format-independent fixed-page text, selection, hit testing, reading order,
//! anchors, annotations, navigation items, and document provider trait.

use crate::bitmap::Bitmap;
use crate::error::{Control, Error, Limits, Result, check_cancelled};
use crate::text::{
    KmpMatcher, MappedText, MetadataEntry, SearchOptions, find_bytes_kmp, find_mapped,
    is_utf8_boundary,
};
use crate::viewport::{PageGeometry, Viewport};

/// Text region flag indicating vertical writing direction (`EXR_REGION_VERTICAL`).
pub const REGION_VERTICAL: u32 = 1;

/// Text region flag indicating invisible text such as PDF render mode 3 (`EXR_REGION_INVISIBLE`).
pub const REGION_INVISIBLE: u32 = 2;

/// Reading-order flag forcing right-to-left base direction (`EXR_READING_RTL`).
pub const READING_RTL: u32 = 1;

/// Reading-order flag forcing vertical columns (`EXR_READING_VERTICAL`).
pub const READING_VERTICAL: u32 = 2;

/// Reading-order flag for Y-down source coordinates (`EXR_READING_Y_DOWN`).
pub const READING_Y_DOWN: u32 = 4;

/// Reading-order flag enabling bidirectional run reordering per line (`EXR_READING_BIDI`).
pub const READING_BIDI: u32 = 8;

/// Link annotation property holding a zero-based internal page index (`EXR_PDF_LINK_PAGE`).
pub const LINK_PAGE: &str = "exr:page";

/// Link annotation property holding a safe external URI (`EXR_PDF_LINK_URI`).
pub const LINK_URI: &str = "exr:uri";

/// Positioned UTF-8 text span with a four-corner native-page quad (`exr_text_region`).
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TextRegion {
    /// Inclusive UTF-8 byte start offset in [`FixedText`].
    pub start: usize,
    /// Exclusive UTF-8 byte end offset in [`FixedText`].
    pub end: usize,
    /// Four ordered corners `[x0, y0, x1, y1, x2, y2, x3, y3]` in native page space.
    pub quad: [f64; 8],
    /// Bitmask of `REGION_VERTICAL` and `REGION_INVISIBLE`.
    pub flags: u32,
}

/// Marked-content byte range associated with a [`FixedText`] snapshot (`exr_pdf_mcid_range`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct McidRange {
    /// Inclusive UTF-8 byte start offset.
    pub start: usize,
    /// Exclusive UTF-8 byte end offset.
    pub end: usize,
    /// Marked-content identifier (`MCID`).
    pub mcid: u32,
    /// `0` for page content stream, or the Form XObject object number.
    pub stream: u32,
}

/// Single entry in a geometric reading-order permutation (`exr_reading_item`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadingItem {
    /// Index into the slice returned by [`FixedText::words`].
    pub word: usize,
    /// Zero-based global line index in reading order.
    pub line: usize,
    /// Zero-based column index from the reading side, or `None` when spanning columns.
    pub column: Option<usize>,
}

/// Immutable validated fixed-page text snapshot (`exr_fixed_text`).
#[derive(Debug, Clone)]
pub struct FixedText {
    // One immutable buffer serves both sized Rust views and C views with
    // a spare final NUL. Embedded NULs are ordinary text bytes.
    terminated: Box<str>,
    regions: Box<[TextRegion]>,
    index: Option<Box<SnapshotIndex>>,
}

#[derive(Debug, Clone)]
struct SnapshotIndex {
    mcids: Box<[McidRange]>,
    ordered: bool,
}

impl FixedText {
    /// Create an empty text snapshot.
    pub fn empty() -> Self {
        Self {
            terminated: "\0".into(),
            regions: Box::default(),
            index: None,
        }
    }

    /// Validate and construct a text snapshot matching `exr_fixed_text_create`.
    pub fn new(
        text: String,
        regions: Vec<TextRegion>,
        mcids: Vec<McidRange>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let size = text.len();
        let count = regions.len();
        let extra_bytes = mcids
            .len()
            .checked_mul(size_of::<McidRange>())
            .ok_or_else(|| Error::limit("Fixed text MCID payload overflows"))?;
        let base_overhead = size_of::<Self>()
            .saturating_add(size)
            .saturating_add(1)
            .saturating_add(extra_bytes);
        if size > Limits::MAX_TEXT
            || count > Limits::MAX_ITEMS
            || base_overhead > Limits::MAX_FIXED_TEXT_SNAPSHOT_BYTES
            || count
                > (Limits::MAX_FIXED_TEXT_SNAPSHOT_BYTES - base_overhead) / size_of::<TextRegion>()
        {
            return Err(Error::limit(
                "Fixed text snapshot exceeds byte/count budget",
            ));
        }

        let bytes = text.as_bytes();
        let mut ordered = true;
        for (i, r) in regions.iter().enumerate() {
            if i.trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            if i > 0 && (r.start < regions[i - 1].start || r.end < regions[i - 1].end) {
                ordered = false;
            }
            if r.start > r.end
                || r.end > size
                || (r.flags & !3u32) != 0
                || !is_utf8_boundary(bytes, r.start)
                || !is_utf8_boundary(bytes, r.end)
            {
                return Err(Error::argument("Invalid fixed text region range/flags"));
            }
            for &coord in &r.quad {
                if !coord.is_finite() || coord.abs() > Limits::MAX_COORD {
                    return Err(Error::argument("Invalid fixed text region quad"));
                }
            }
        }
        for m in &mcids {
            if m.start > m.end
                || m.end > size
                || !is_utf8_boundary(bytes, m.start)
                || !is_utf8_boundary(bytes, m.end)
            {
                return Err(Error::argument("Invalid fixed text MCID range"));
            }
        }

        check_cancelled(control)?;
        // Ordered text without marked-content references needs no index.
        let index = if ordered && mcids.is_empty() {
            None
        } else {
            let used = base_overhead + count * size_of::<TextRegion>();
            if size_of::<SnapshotIndex>() > Limits::MAX_FIXED_TEXT_SNAPSHOT_BYTES - used {
                return Err(Error::limit("Fixed text index exceeds byte budget"));
            }
            Some(Box::new(SnapshotIndex {
                mcids: mcids.into_boxed_slice(),
                ordered,
            }))
        };
        let mut terminated = text;
        terminated.reserve_exact(1);
        terminated.push('\0');
        Ok(Self {
            terminated: terminated.into_boxed_str(),
            regions: regions.into_boxed_slice(),
            index,
        })
    }

    /// Borrow the page's extracted UTF-8 text (may contain embedded `\0`).
    pub fn as_str(&self) -> &str {
        &self.terminated[..self.terminated.len() - 1]
    }

    /// Borrow the page's extracted UTF-8 bytes.
    pub fn as_bytes(&self) -> &[u8] {
        self.as_str().as_bytes()
    }

    /// Borrow the text including one additional NUL byte after the sized range.
    /// Embedded NULs may also occur inside the text.
    pub fn as_bytes_with_nul(&self) -> &[u8] {
        self.terminated.as_bytes()
    }

    /// Borrow the positioned glyph/ligature/run regions in provider order.
    pub fn regions(&self) -> &[TextRegion] {
        &self.regions
    }

    /// Borrow optional marked-content byte ranges.
    pub fn mcids(&self) -> &[McidRange] {
        self.index.as_ref().map_or(&[], |i| &i.mcids)
    }

    /// Approximate owned memory size matching `exr_fixed_text_memory_size`.
    pub fn memory_size(&self) -> usize {
        size_of::<Self>()
            + self.terminated.len()
            + std::mem::size_of_val(self.regions())
            + self.index.as_ref().map_or(0, |i| {
                size_of::<SnapshotIndex>() + std::mem::size_of_val(&*i.mcids)
            })
    }

    /// Exact case-sensitive UTF-8 byte search (`exr_fixed_text_find`).
    pub fn find(
        &self,
        query: &str,
        from: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(usize, usize)>> {
        find_bytes_kmp(self.as_bytes(), query.as_bytes(), from, control)
    }

    /// Search with optional Unicode normalization and case folding, returning
    /// exact UTF-8 byte ranges in the original text.
    pub fn find_with_options(
        &self,
        query: &str,
        from: usize,
        options: SearchOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(usize, usize)>> {
        if options.case_sensitive && !options.normalize_unicode {
            return self.find(query, from, control);
        }
        find_mapped(self.as_str(), query, from, options, control)
    }

    /// Return whole overlapping regions for UTF-8 byte range `[start, end)` in
    /// provider order without subdividing ligatures (`exr_fixed_text_select`).
    pub fn select(
        &self,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<TextRegion>> {
        let bytes = self.as_bytes();
        if start > end
            || end > bytes.len()
            || !is_utf8_boundary(bytes, start)
            || !is_utf8_boundary(bytes, end)
        {
            return Err(Error::argument("Invalid fixed text selection"));
        }
        check_cancelled(control)?;
        if start == end {
            return Ok(Vec::new());
        }
        let ordered = self.index.as_ref().is_none_or(|i| i.ordered);
        let first = if ordered {
            self.regions.partition_point(|r| r.end <= start)
        } else {
            0
        };
        let mut out = Vec::new();
        for (idx, r) in self.regions[first..].iter().enumerate() {
            if idx.trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            if ordered && r.start >= end {
                break;
            }
            if r.start < r.end && r.start < end && start < r.end {
                out.push(*r);
            }
        }
        Ok(out)
    }

    /// Nearest source-space quad within `max_distance`, ignoring `exclude_flags`
    /// (`exr_fixed_text_hit`). Ties preserve the first provider region.
    pub fn hit(
        &self,
        x: f64,
        y: f64,
        max_distance: f64,
        exclude_flags: u32,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        if !x.is_finite()
            || !y.is_finite()
            || x.abs() > Limits::MAX_COORD
            || y.abs() > Limits::MAX_COORD
            || !max_distance.is_finite()
            || max_distance < 0.0
            || max_distance > Limits::MAX_COORD
            || (exclude_flags & !3u32) != 0
        {
            return Err(Error::argument("Invalid fixed text hit request"));
        }
        check_cancelled(control)?;
        let mut best = max_distance * max_distance;
        let mut found: Option<usize> = None;
        for (i, region) in self.regions.iter().enumerate() {
            if i.trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            if (region.flags & exclude_flags) != 0 {
                continue;
            }
            let distance = quad_distance_sq(&region.quad, x, y);
            if distance <= best && (found.is_none() || distance < best) {
                found = Some(i);
                best = distance;
            }
        }
        Ok(found)
    }

    /// Group adjacent regions on a common affine baseline into words (`exr_fixed_text_words`).
    pub fn words(&self) -> Vec<TextRegion> {
        let mut out: Vec<TextRegion> = Vec::new();
        for &r in &self.regions {
            let Some(slice) = self.as_str().get(r.start..r.end) else {
                continue;
            };
            let mut chars = slice.chars();
            let Some(first) = chars.next() else {
                continue;
            };
            if chars.next().is_none() && is_fixed_space(first) {
                continue;
            }
            if let Some(prev) = out.last_mut()
                && join_word(prev, &r)
            {
                continue;
            }
            out.push(r);
        }
        out
    }

    /// Compute geometric reading order over [`FixedText::words`] (`exr_fixed_text_reading_order`).
    pub fn reading_order(&self, mut flags: u32) -> Result<Vec<ReadingItem>> {
        let allowed = READING_RTL | READING_VERTICAL | READING_Y_DOWN | READING_BIDI;
        if (flags & !allowed) != 0 {
            return Err(Error::argument("Invalid reading order arguments"));
        }
        let words = self.words();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        if words.len() > Limits::MAX_READING_ORDER_WORDS {
            return Err(Error::limit("Reading order exceeds 262144 words"));
        }
        let vertical_words = words
            .iter()
            .filter(|w| (w.flags & REGION_VERTICAL) != 0)
            .count();
        let vertical = (flags & READING_VERTICAL) != 0 || vertical_words > words.len() / 2;

        let mut kinds = Vec::new();
        if !vertical && (flags & READING_BIDI) != 0 {
            let mut left = 0usize;
            let mut right = 0usize;
            kinds.reserve(words.len());
            for w in &words {
                let kind = word_bidi_class(self.as_str(), w);
                if kind == BidiClass::Ltr {
                    left += 1;
                } else if kind == BidiClass::Rtl {
                    right += 1;
                }
                kinds.push(kind);
            }
            if right > left {
                flags |= READING_RTL;
            }
        }

        let mut boxes: Vec<WordBox> = words
            .iter()
            .enumerate()
            .map(|(i, w)| WordBox::project(w, i, flags, vertical))
            .collect();

        boxes.sort_by(|a, b| a.height.total_cmp(&b.height));
        let mut em = boxes[boxes.len() / 2].height;
        if em == 0.0 {
            em = 1.0;
        }

        let mut runs = make_runs(&mut boxes, em, vertical);
        layout_sections(&mut runs, em, vertical);

        let mut out = Vec::with_capacity(words.len());
        let mut line = 0usize;
        for (idx, run) in runs.iter().enumerate() {
            if idx > 0 && (run.row != runs[idx - 1].row || run.column != runs[idx - 1].column) {
                line += 1;
            }
            let col = if run.column == usize::MAX {
                None
            } else {
                Some(run.column)
            };
            for box_item in &boxes[run.begin..run.end] {
                out.push(ReadingItem {
                    word: box_item.word,
                    line,
                    column: col,
                });
            }
        }

        if !kinds.is_empty() {
            let rtl = (flags & READING_RTL) != 0;
            let mut i = 0;
            while i < out.len() {
                let mut j = i + 1;
                while j < out.len() && out[j].line == out[i].line {
                    j += 1;
                }
                reorder_line(&mut out[i..j], &mut kinds, rtl);
                i = j;
            }
        }
        Ok(out)
    }
}

/// Resolution status for [`FixedAnchor`] (`exr_anchor_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorState {
    /// Quote/context could not be matched uniquely in the snapshot.
    Missing = 0,
    /// Unique best match located.
    Found = 1,
    /// Multiple distinct positions tied for the best match score.
    Ambiguous = 2,
    /// Legacy offset-only anchor without an exact quote.
    Legacy = 3,
}

/// Result of resolving a [`FixedAnchor`] (`exr_anchor_match`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnchorMatch {
    /// Resolution state.
    pub state: AnchorState,
    /// Matched UTF-8 range when `state == AnchorState::Found`.
    pub range: Option<(usize, usize)>,
}

/// Portable fixed-page text quote anchor (`exr_fixed_anchor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAnchor {
    /// Original UTF-8 byte start offset (advisory only; never overrides ambiguity).
    pub start: usize,
    /// Original UTF-8 byte end offset.
    pub end: usize,
    /// Non-empty page identifier.
    pub page_id: String,
    /// Exact selected UTF-8 bytes (up to 64 KiB, preserves embedded NUL).
    pub exact: String,
    /// Preceding context (up to 32 Unicode scalars / 128 bytes).
    pub prefix: String,
    /// Following context (up to 32 Unicode scalars / 128 bytes).
    pub suffix: String,
}

impl FixedAnchor {
    /// Create an anchor for byte range `[start, end)` in `snapshot` (`exr_fixed_anchor_create`).
    pub fn create(page_id: &str, snapshot: &FixedText, start: usize, end: usize) -> Result<Self> {
        let bytes = snapshot.as_bytes();
        if start > end
            || end > bytes.len()
            || !is_utf8_boundary(bytes, start)
            || !is_utf8_boundary(bytes, end)
        {
            return Err(Error::argument("Invalid fixed anchor range"));
        }
        if end - start > Limits::ANCHOR_QUOTE_LIMIT {
            return Err(Error::limit("Fixed anchor quote exceeds 64 KiB"));
        }
        validate_page_id(page_id)?;

        let mut left = start;
        for _ in 0..Limits::ANCHOR_CONTEXT_SCALARS {
            if left == 0 {
                break;
            }
            left -= 1;
            while left > 0 && (bytes[left] & 0xc0) == 0x80 {
                left -= 1;
            }
        }
        // Keep context within ANCHOR_CONTEXT_BYTES (match C selector validation ceiling).
        while start - left > Limits::ANCHOR_CONTEXT_BYTES {
            left += 1;
            while left < start && (bytes[left] & 0xc0) == 0x80 {
                left += 1;
            }
        }

        let mut right = end;
        for ch in snapshot.as_str()[end..]
            .chars()
            .take(Limits::ANCHOR_CONTEXT_SCALARS)
        {
            if right - end + ch.len_utf8() > Limits::ANCHOR_CONTEXT_BYTES {
                break;
            }
            right += ch.len_utf8();
        }

        Ok(Self {
            start,
            end,
            page_id: page_id.to_owned(),
            exact: snapshot.as_str()[start..end].to_owned(),
            prefix: snapshot.as_str()[left..start].to_owned(),
            suffix: snapshot.as_str()[end..right].to_owned(),
        })
    }

    /// Validate anchor fields and size/context bounds (`exr_fixed_anchor_validate`).
    pub fn validate(&self) -> Result<()> {
        validate_page_id(&self.page_id)?;
        if self.start > self.end {
            return Err(Error::argument("Invalid fixed anchor selector"));
        }
        if self.start != usize::MAX
            && self.end != usize::MAX
            && self.end - self.start != self.exact.len()
        {
            return Err(Error::argument("Invalid fixed anchor selector"));
        }
        if self.exact.len() > Limits::ANCHOR_QUOTE_LIMIT {
            return Err(Error::limit("Fixed anchor quote exceeds 64 KiB"));
        }
        validate_context(&self.prefix)?;
        validate_context(&self.suffix)?;
        Ok(())
    }

    /// Resolve this anchor against `snapshot` (`exr_fixed_anchor_resolve`).
    pub fn resolve(
        &self,
        page_id: &str,
        snapshot: &FixedText,
        control: Option<&Control<'_>>,
    ) -> Result<AnchorMatch> {
        validate_page_id(page_id)?;
        self.validate()?;
        check_cancelled(control)?;
        if page_id != self.page_id {
            return Ok(AnchorMatch {
                state: AnchorState::Missing,
                range: None,
            });
        }
        let text = snapshot.as_bytes();
        let mut search = AnchorSearch {
            text,
            exact: self.exact.as_bytes(),
            prefix: self.prefix.as_bytes(),
            suffix: self.suffix.as_bytes(),
            best_score: 0,
            best_start: 0,
            tied: false,
        };
        if search.exact.is_empty() {
            if search.prefix.is_empty() != search.suffix.is_empty() {
                search.candidate(if search.prefix.is_empty() {
                    0
                } else {
                    text.len()
                });
                if search.best_score == 2 {
                    check_cancelled(control)?;
                    return Ok(search.finish());
                }
            }
            if !search.prefix.is_empty() {
                search.scan(search.prefix, true, control)?;
            }
            if !search.suffix.is_empty() {
                search.scan(search.suffix, false, control)?;
            }
            if search.prefix.is_empty() && search.suffix.is_empty() && text.is_empty() {
                search.candidate(0);
            }
        } else {
            search.scan(search.exact, false, control)?;
        }
        Ok(search.finish())
    }
}

/// Page annotation snapshot (`exr_page_annotation`).
#[derive(Debug, Clone, PartialEq)]
pub struct PageAnnotation {
    /// Optional annotation name (`/NM`).
    pub id: String,
    /// Annotation subtype (`/Subtype`), e.g. `"Link"`, `"Text"`, `"Widget"`.
    pub kind: String,
    /// Normalized bounds `[x0, y0, x1, y1]` in native page space.
    pub bounds: [f64; 4],
    /// Optional highlight/link quads in native page space.
    pub quads: Vec<[f64; 8]>,
    /// Format-specific key/value metadata (links carry `exr:page` or `exr:uri`).
    pub properties: Vec<MetadataEntry>,
}

impl PageAnnotation {
    /// Return the resolved internal zero-based target page if this is a link to a page.
    pub fn link_page(&self) -> Option<usize> {
        self.properties
            .iter()
            .find(|e| e.key == LINK_PAGE)
            .and_then(|e| e.value.parse::<usize>().ok())
    }

    /// Return the resolved external URI if this is a link to a safe URI.
    pub fn link_uri(&self) -> Option<&str> {
        self.properties
            .iter()
            .find(|e| e.key == LINK_URI)
            .map(|e| e.value.as_str())
    }
}

/// Directory entry describing one fixed page (`exr_fixed_page`).
#[derive(Debug, Clone, PartialEq)]
pub struct FixedPage {
    /// Unique stable page ID (e.g. `"page-1"`).
    pub id: String,
    /// Optional human-readable page label from `/PageLabels` (empty if absent).
    pub label: String,
    /// Native page coordinate geometry.
    pub geometry: PageGeometry,
}

/// Flattened outline or tagged structure entry (`exr_pdf_navigation_item`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationItem {
    /// Parent index inside the returned slice, or `None` at the root level.
    pub parent: Option<usize>,
    /// Zero-based destination page index, or `None` if unresolved/absent.
    pub page: Option<usize>,
    /// Outline title text when `tagged == false`.
    pub title: Option<String>,
    /// Alternate text (`/Alt`) for tagged structure items.
    pub alt: Option<String>,
    /// Structure type role (e.g. `"P"`, `"Figure"`, `"Span"`) for tagged items.
    pub role: String,
    /// `true` for structure-tree elements, `false` for document outline items.
    pub tagged: bool,
}

/// Reference linking a structure navigation item to a content MCID (`exr_pdf_mcid_ref`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McidRef {
    /// Index into the returned navigation slice.
    pub item: usize,
    /// Zero-based page index if known.
    pub page: Option<usize>,
    /// Marked-content identifier.
    pub mcid: u32,
    /// `0` for page content stream, or Form XObject object number.
    pub stream: u32,
}

/// Linearized PDF prefix metadata (`exr_pdf_linearized_info`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinearizedInfo {
    /// Whether a valid `/Linearized` dictionary was found at the start of the stream.
    pub linearized: bool,
    /// Declared total file length (`/L`).
    pub file_length: u64,
    /// Hint stream byte offset (`/H[0]`).
    pub hint_offset: u64,
    /// Hint stream byte length (`/H[1]`).
    pub hint_length: u64,
    /// End byte offset of first page (`/E`).
    pub first_page_end: u64,
    /// Main cross-reference offset (`/T`).
    pub main_xref: u64,
    /// First page object number (`/O`).
    pub first_page_object: u32,
    /// Declared page count (`/N`).
    pub page_count: u32,
    /// Zero-based index of the first page (`/P`, default 0).
    pub first_page_index: u32,
}

/// Cross-page document search match (`exr_search_match`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    /// Inclusive global UTF-8 byte start offset across concatenated pages.
    pub start: usize,
    /// Exclusive global UTF-8 byte end offset.
    pub end: usize,
    /// Zero-based page holding `start`.
    pub start_page: usize,
    /// Byte offset of `start` within `start_page`.
    pub start_offset: usize,
    /// Zero-based page holding `end` (or the last contributing byte).
    pub end_page: usize,
    /// Exclusive byte offset of `end` within `end_page`.
    pub end_offset: usize,
}

/// Pixel rectangle inside a scaled, rotated, cropped viewport for tile rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileRect {
    /// Left pixel offset in viewport space.
    pub x: u32,
    /// Top pixel offset in viewport space.
    pub y: u32,
    /// Tile width in pixels (must be non-zero).
    pub width: u32,
    /// Tile height in pixels (must be non-zero).
    pub height: u32,
}

/// Rendering options (`exr_fixed_render_options`).
#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    /// Output channels: `0`/`1` for grayscale, `4` for straight RGBA.
    pub channels: u32,
    /// Background color packed as `0xRRGGBBAA` (default opaque white `0xFFFF_FFFF`).
    pub background: u32,
    /// Optional mask memory budget (`0` selects default).
    pub mask_budget: usize,
    /// Optional per-group/layer memory budget (`0` selects 64 MiB).
    pub layer_budget: usize,
    /// Optional raster work budget (`0` selects 268,435,456).
    pub work_budget: usize,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            channels: 4,
            background: 0xFFFF_FFFF,
            mask_budget: 0,
            layer_budget: 0,
            work_budget: 0,
        }
    }
}

/// Format-independent fixed-layout document interface (`exr_fixed_document`).
///
/// Implemented by PDF now, and designed so CBZ, PPT, and PPTX plug into the
/// same surface without changing callers or CLI tooling.
pub trait FixedDocument {
    /// Document title (usually filename or empty string).
    fn title(&self) -> &str;

    /// Total number of pages.
    fn page_count(&self) -> usize;

    /// Borrow metadata for a single page directory entry.
    fn page_at(&self, page: usize) -> Result<FixedPage>;

    /// Return the full page directory.
    fn pages(&self) -> Result<Vec<FixedPage>> {
        (0..self.page_count()).map(|i| self.page_at(i)).collect()
    }

    /// Compute the [`Viewport`] for `page` at `scale`.
    fn viewport(&self, page: usize, scale: f64) -> Result<Viewport> {
        let info = self.page_at(page)?;
        Viewport::new(&info.geometry, scale)
    }

    /// Render a full page at `scale`.
    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap>;

    /// Render a tile rectangle in the rotated, cropped, scaled viewport.
    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap>;

    /// Load an owned text snapshot for `page` (empty pages return an empty snapshot).
    fn load_text(&self, page: usize, control: Option<&Control<'_>>) -> Result<FixedText>;

    /// Strict text load: returns `Status::NoTextLayer` for an empty page (`exr_fixed_page_text`).
    fn page_text(&self, page: usize, control: Option<&Control<'_>>) -> Result<FixedText> {
        let text = self.load_text(page, control)?;
        if text.as_bytes().is_empty() {
            return Err(Error::no_text_layer("Page has no text layer"));
        }
        Ok(text)
    }

    /// Load document metadata entries.
    fn load_metadata(&self, control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>>;

    /// Load annotations and resolved links for `page`.
    fn load_annotations(
        &self,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>>;

    /// Hit-test a native page coordinate, returning the matching region and first scalar.
    fn character_at(
        &self,
        page: usize,
        x: f64,
        y: f64,
        control: Option<&Control<'_>>,
    ) -> Result<(TextRegion, char)> {
        if !x.is_finite()
            || !y.is_finite()
            || x.abs() > Limits::MAX_COORD
            || y.abs() > Limits::MAX_COORD
        {
            return Err(Error::argument("Invalid character hit input/output"));
        }
        let text = self.page_text(page, control)?;
        let hit = text
            .hit(x, y, 0.0, REGION_INVISIBLE, control)?
            .ok_or_else(|| Error::no_text_at_point("No visible text at this point"))?;
        let region = text.regions()[hit];
        let ch = text
            .as_str()
            .get(region.start..region.end)
            .and_then(|s| s.chars().next())
            .ok_or_else(|| Error::no_text_at_point("No character in this text region"))?;
        Ok((region, ch))
    }

    /// Exact case-sensitive cross-page UTF-8 search (`exr_document_search`).
    ///
    /// Pages are concatenated logically without inserted separators; at most
    /// one page's text is held in memory at a time.
    fn search(
        &self,
        offset: usize,
        needle: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<SearchMatch>> {
        let matcher = KmpMatcher::new(needle.as_bytes(), control)?;
        let count = self.page_count();
        let mut bases = Vec::with_capacity(count + 1);
        let mut total = 0usize;
        let mut j = 0usize;
        for page in 0..count {
            bases.push(total);
            let text = match self.page_text(page, control) {
                Ok(t) => t,
                Err(err) if err.status == crate::error::Status::NoTextLayer => continue,
                Err(err) => return Err(err),
            };
            let bytes = text.as_bytes();
            if bytes.len() > usize::MAX - total {
                return Err(Error::limit("Document text offsets overflow"));
            }
            let start_i = if offset > total {
                let mut rel = (offset - total).min(bytes.len());
                while rel < bytes.len() && (bytes[rel] & 0xc0) == 0x80 {
                    rel += 1;
                }
                rel
            } else {
                0
            };
            if let Some(end_rel) = matcher.scan_from(bytes, start_i, &mut j, control)? {
                let start = total + end_rel - needle.len();
                let mut first = page;
                while first > 0 && bases[first] > start {
                    first -= 1;
                }
                while first < page && bases[first + 1] <= start {
                    first += 1;
                }
                return Ok(Some(SearchMatch {
                    start,
                    end: total + end_rel,
                    start_page: first,
                    start_offset: start - bases[first],
                    end_page: page,
                    end_offset: end_rel,
                }));
            }
            total += bytes.len();
        }
        if total == 0 {
            return Err(Error::no_text_layer("Document has no text layer"));
        }
        Ok(None)
    }

    /// Search across pages with optional Unicode normalization and case folding.
    fn search_with_options(
        &self,
        offset: usize,
        needle: &str,
        options: SearchOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Option<SearchMatch>> {
        if options.case_sensitive && !options.normalize_unicode {
            return self.search(offset, needle, control);
        }
        let mut search = PageSearch::new(needle, options, control)?;
        let mut total = 0;
        let mut pages = Vec::new();
        let mut pending = String::new();
        let mut pending_base = 0;
        for page in 0..self.page_count() {
            check_cancelled(control)?;
            let result = self.page_text(page, control);
            check_cancelled(control)?;
            let text = match result {
                Ok(text) => text,
                Err(err) if err.status == crate::error::Status::NoTextLayer => continue,
                Err(err) => {
                    if err.status != crate::error::Status::Cancelled
                        && let Some(range) = search.scan(&pending, pending_base, control)?
                    {
                        return page_match(&pages, range, control);
                    }
                    return Err(err);
                }
            };
            let len = text.as_bytes().len();
            if len > Limits::MAX_TEXT.saturating_sub(total) {
                return Err(Error::limit("Combined document text exceeds search budget"));
            }
            pages.push((page, total, total + len));
            let from =
                crate::text::round_forward_utf8(text.as_bytes(), offset.saturating_sub(total));
            let mut stable = 0;
            // A starter on the next page may close a combining sequence from
            // the current page. Keep only that sequence across page boundaries.
            for (index, ch) in text.as_str()[from..].char_indices() {
                if index.is_multiple_of(4096) {
                    check_cancelled(control)?;
                }
                let starter = !options.normalize_unicode
                    || unicode_normalization::char::canonical_combining_class(ch) == 0;
                if starter && pending.len() >= 8192 {
                    if let Some(range) = search.scan(&pending, pending_base, control)? {
                        return page_match(&pages, range, control);
                    }
                    pending.clear();
                }
                if pending.is_empty() {
                    pending_base = total + from + index;
                }
                if starter {
                    stable = pending.len();
                }
                pending.push(ch);
            }
            total += len;
            if !options.normalize_unicode {
                stable = pending.len();
            }
            if stable > 0 {
                if let Some(range) = search.scan(&pending[..stable], pending_base, control)? {
                    return page_match(&pages, range, control);
                }
                pending.drain(..stable);
                pending_base += stable;
            }
        }
        check_cancelled(control)?;
        if total == 0 {
            return Err(Error::no_text_layer("Document has no text layer"));
        }
        if offset > total {
            return Err(Error::argument("Invalid text search"));
        }
        if let Some(range) = search.scan(&pending, pending_base, control)? {
            return page_match(&pages, range, control);
        }
        Ok(None)
    }

    /// Collect all non-overlapping matches starting from `from`.
    fn search_all(
        &self,
        from: usize,
        needle: &str,
        options: SearchOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<SearchMatch>> {
        let mut matches = Vec::new();
        let mut cursor = from;
        loop {
            match self.search_with_options(cursor, needle, options, control) {
                Ok(Some(m)) => {
                    cursor = m.end.max(cursor + 1);
                    matches.push(m);
                }
                Ok(None) => break,
                Err(err) => return Err(err),
            }
        }
        Ok(matches)
    }
}

/// Keep only projected character starts in the active KMP prefix, so a
/// cross-page match can be mapped back without retaining all preceding text.
struct PageSearch {
    matcher: KmpMatcher,
    options: SearchOptions,
    pattern_len: usize,
    projected: usize,
    state: usize,
    starts: std::collections::VecDeque<(usize, usize)>,
}

impl PageSearch {
    fn new(query: &str, options: SearchOptions, control: Option<&Control<'_>>) -> Result<Self> {
        check_cancelled(control)?;
        if query.len() > Limits::MAX_QUERY {
            return Err(Error::limit("Search query exceeds 1 MiB"));
        }
        let pattern = MappedText::build(query, 0, options).projected;
        Ok(Self {
            matcher: KmpMatcher::new(pattern.as_bytes(), control)?,
            options,
            pattern_len: pattern.len(),
            projected: 0,
            state: 0,
            starts: std::collections::VecDeque::new(),
        })
    }

    fn scan(
        &mut self,
        text: &str,
        base: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(usize, usize)>> {
        if text.is_empty() {
            return Ok(None);
        }
        check_cancelled(control)?;
        let block = MappedText::build(text, base, self.options);
        let found =
            self.matcher
                .scan_from(block.projected.as_bytes(), 0, &mut self.state, control)?;
        let end = found.unwrap_or(block.projected.len());
        let next = self
            .projected
            .checked_add(end)
            .ok_or_else(|| Error::limit("Projected text offsets overflow"))?;
        let keep = next - self.state;
        while self.starts.front().is_some_and(|&(at, _)| at < keep) {
            self.starts.pop_front();
        }
        let until = block.char_map.partition_point(|&(at, _, _)| at < end);
        let begin = block
            .char_map
            .partition_point(|&(at, _, _)| at < keep.saturating_sub(self.projected));
        self.starts.extend(
            block.char_map[begin..until]
                .iter()
                .map(|&(at, start, _)| (self.projected + at, start)),
        );
        self.projected = next;
        if found.is_some() {
            let start = self
                .starts
                .front()
                .filter(|&&(at, _)| at == next - self.pattern_len)
                .ok_or_else(|| Error::format("Missing projected match start"))?
                .1;
            return Ok(Some((start, block.char_map[until - 1].2)));
        }
        Ok(None)
    }
}

fn page_match(
    pages: &[(usize, usize, usize)],
    (start, end): (usize, usize),
    control: Option<&Control<'_>>,
) -> Result<Option<SearchMatch>> {
    check_cancelled(control)?;
    let locate = |byte: usize| {
        pages
            .get(pages.partition_point(|&(_, _, stop)| stop <= byte))
            .ok_or_else(|| Error::format("Search match outside page ranges"))
    };
    let &(start_page, start_base, _) = locate(start)?;
    let &(end_page, end_base, _) = locate(end - 1)?;
    Ok(Some(SearchMatch {
        start,
        end,
        start_page,
        start_offset: start - start_base,
        end_page,
        end_offset: end - end_base,
    }))
}

fn validate_page_id(id: &str) -> Result<()> {
    if id.is_empty() {
        return Err(Error::argument("Missing fixed anchor page ID"));
    }
    if id.len() > Limits::MAX_PAGE_STRING_BYTES {
        return Err(Error::limit("Anchor page ID exceeds 64 KiB"));
    }
    Ok(())
}

fn validate_context(s: &str) -> Result<()> {
    if s.len() > Limits::ANCHOR_CONTEXT_BYTES {
        return Err(Error::limit("Fixed anchor context exceeds 128 bytes"));
    }
    if s.chars().count() > Limits::ANCHOR_CONTEXT_SCALARS {
        return Err(Error::limit(
            "Fixed anchor context exceeds 32 Unicode scalars",
        ));
    }
    Ok(())
}

struct AnchorSearch<'a> {
    text: &'a [u8],
    exact: &'a [u8],
    prefix: &'a [u8],
    suffix: &'a [u8],
    best_score: u32,
    best_start: usize,
    tied: bool,
}

impl AnchorSearch<'_> {
    fn candidate(&mut self, at: usize) {
        if at > self.text.len() || self.exact.len() > self.text.len() - at {
            return;
        }
        let end = at + self.exact.len();
        if !is_utf8_boundary(self.text, at) || !is_utf8_boundary(self.text, end) {
            return;
        }
        let mut score = 0u32;
        if if self.prefix.is_empty() {
            at == 0
        } else {
            self.prefix.len() <= at && &self.text[at - self.prefix.len()..at] == self.prefix
        } {
            score += 1;
        }
        if if self.suffix.is_empty() {
            end == self.text.len()
        } else {
            self.suffix.len() <= self.text.len() - end
                && &self.text[end..end + self.suffix.len()] == self.suffix
        } {
            score += 1;
        }
        if score == 0 {
            return;
        }
        if score > self.best_score {
            self.best_score = score;
            self.best_start = at;
            self.tied = false;
        } else if score == self.best_score && at != self.best_start {
            self.tied = true;
        }
    }

    fn scan(&mut self, pattern: &[u8], after: bool, control: Option<&Control<'_>>) -> Result<()> {
        if self.best_score == 2 && self.tied {
            return Ok(());
        }
        if pattern.len() > self.text.len() {
            return Ok(());
        }
        let matcher = KmpMatcher::new(pattern, control)?;
        let mut j = 0usize;
        for (i, &byte) in self.text.iter().enumerate() {
            // Matcher construction already polled before this scan.
            if i != 0 && i.trailing_zeros() >= 12 {
                check_cancelled(control)?;
            }
            while j > 0 && byte != pattern[j] {
                j = matcher.prefix[j - 1] as usize;
            }
            if byte == pattern[j] {
                j += 1;
            }
            if j == pattern.len() {
                let at = if after { i + 1 } else { i + 1 - pattern.len() };
                self.candidate(at);
                if self.best_score == 2 && self.tied {
                    return Ok(());
                }
                j = matcher.prefix[j - 1] as usize;
            }
        }
        Ok(())
    }

    fn finish(self) -> AnchorMatch {
        if self.best_score == 0 {
            AnchorMatch {
                state: AnchorState::Missing,
                range: None,
            }
        } else if self.tied {
            AnchorMatch {
                state: AnchorState::Ambiguous,
                range: None,
            }
        } else {
            AnchorMatch {
                state: AnchorState::Found,
                range: Some((self.best_start, self.best_start + self.exact.len())),
            }
        }
    }
}

fn quad_distance_sq(quad: &[f64; 8], px: f64, py: f64) -> f64 {
    let mut inside = false;
    let mut best = f64::INFINITY;
    let mut prev = 3usize;
    for curr in 0..4usize {
        let ax = quad[prev * 2];
        let ay = quad[prev * 2 + 1];
        let bx = quad[curr * 2];
        let by = quad[curr * 2 + 1];
        let dx = bx - ax;
        let dy = by - ay;
        let len_sq = dx * dx + dy * dy;
        let proj = if len_sq == 0.0 {
            0.0
        } else {
            (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
        };
        let ex = px - (ax + proj * dx);
        let ey = py - (ay + proj * dy);
        let dist_sq = ex * ex + ey * ey;
        if dist_sq < best {
            best = dist_sq;
        }
        if (ay > py) != (by > py) && px < ax + (py - ay) * (bx - ax) / (by - ay) {
            inside = !inside;
        }
        prev = curr;
    }
    if inside { 0.0 } else { best }
}

/// Spaces and mapped control characters separate words.
fn is_fixed_space(c: char) -> bool {
    matches!(
        c,
        '\0'..=' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200b}' | '\u{2028}' | '\u{2029}'
            | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn join_word(first: &mut TextRegion, second: &TextRegion) -> bool {
    let ux = first.quad[2] - first.quad[0];
    let uy = first.quad[3] - first.quad[1];
    let vx = second.quad[2] - second.quad[0];
    let vy = second.quad[3] - second.quad[1];
    let u_len = ux.hypot(uy);
    let v_len = vx.hypot(vy);
    let height = (first.quad[6] - first.quad[0]).hypot(first.quad[7] - first.quad[1]);
    if first.flags != second.flags
        || first.end != second.start
        || height == 0.0
        || u_len == 0.0
        || v_len == 0.0
        || ux * vx + uy * vy < 0.999 * u_len * v_len
    {
        return false;
    }
    for side in 0..2usize {
        let left = if side != 0 { 0 } else { 2 };
        let right = 2 - left;
        let dx = second.quad[right] - first.quad[left];
        let dy = second.quad[right + 1] - first.quad[left + 1];
        if (dx * ux + dy * uy).abs() > 0.2 * height * u_len
            || (dx * uy - dy * ux).abs() > 0.08 * height * u_len
        {
            continue;
        }
        if ((second.quad[6] - second.quad[0]) - (first.quad[6] - first.quad[0]))
            .hypot((second.quad[7] - second.quad[1]) - (first.quad[7] - first.quad[1]))
            > 0.1 * height
        {
            return false;
        }
        first.quad[left] = second.quad[left];
        first.quad[left + 1] = second.quad[left + 1];
        first.quad[6 - left] = second.quad[6 - left];
        first.quad[7 - left] = second.quad[7 - left];
        first.end = second.end;
        return true;
    }
    false
}

#[derive(Clone, Copy)]
struct WordBox {
    left: f64,
    right: f64,
    y: f64,
    height: f64,
    word: usize,
    row: usize,
}

impl WordBox {
    fn project(word: &TextRegion, index: usize, flags: u32, vertical: bool) -> Self {
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut top = f64::INFINITY;
        let mut bottom = f64::NEG_INFINITY;
        let x_sign = if (flags & READING_RTL) != 0 {
            -1.0
        } else {
            1.0
        };
        let y_sign = if (flags & READING_Y_DOWN) != 0 {
            1.0
        } else {
            -1.0
        };
        for i in (0..8).step_by(2) {
            let x = word.quad[i] * x_sign;
            let y = word.quad[i + 1] * y_sign;
            if vertical {
                left = left.min(y);
                right = right.max(y);
                top = top.min(x);
                bottom = bottom.max(x);
            } else {
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
        Self {
            left,
            right,
            y: f64::midpoint(top, bottom),
            height: bottom - top,
            word: index,
            row: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct LineRun {
    left: f64,
    right: f64,
    y: f64,
    begin: usize,
    end: usize,
    row: usize,
    band: usize,
    column: usize,
}

fn make_runs(boxes: &mut [WordBox], em: f64, vertical: bool) -> Vec<LineRun> {
    boxes.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.word.cmp(&b.word)));
    let mut row = 0usize;
    let mut y = boxes[0].y;
    for b in boxes.iter_mut() {
        if b.y - y > 0.55 * em {
            row += 1;
            y = b.y;
        }
        b.row = row;
    }
    boxes.sort_by(|a, b| {
        a.row
            .cmp(&b.row)
            .then_with(|| a.left.total_cmp(&b.left))
            .then_with(|| a.word.cmp(&b.word))
    });
    let mut runs: Vec<LineRun> = Vec::new();
    for (i, b) in boxes.iter().enumerate() {
        let split = match runs.last() {
            None => true,
            Some(last) => last.row != b.row || (!vertical && b.left - last.right > 1.25 * em),
        };
        if split {
            runs.push(LineRun {
                left: b.left,
                right: b.right,
                y: b.y,
                begin: i,
                end: i + 1,
                row: b.row,
                band: 0,
                column: 0,
            });
        } else if let Some(last) = runs.last_mut() {
            last.end = i + 1;
            last.right = last.right.max(b.right);
        }
    }
    runs
}

fn find_gutters(runs: &mut [LineRun], em: f64) -> Vec<f64> {
    const MAX_GUTTERS: usize = 7;
    const CANDIDATES: usize = 16;
    runs.sort_by(|a, b| {
        a.left
            .total_cmp(&b.left)
            .then_with(|| a.begin.cmp(&b.begin))
    });
    let mut best: [(usize, usize); CANDIDATES] = [(0, 0); CANDIDATES];
    let mut i = 0;
    while i < runs.len() {
        let mut j = i + 1;
        while j < runs.len() && runs[j].left - runs[i].left <= em {
            j += 1;
        }
        if j - i >= 2 {
            let mut cur = (i, j);
            for slot in &mut best {
                if cur.1 - cur.0 > slot.1 - slot.0 {
                    std::mem::swap(slot, &mut cur);
                }
            }
        }
        i = j;
    }

    let mut cuts: Vec<f64> = Vec::new();
    for &(begin, end) in &best {
        if end == 0 || cuts.len() >= MAX_GUTTERS {
            break;
        }
        let edge = runs[begin].left;
        if edge - runs[0].left < 2.0 * em {
            continue;
        }
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for r in &runs[begin..end] {
            low = low.min(r.y);
            high = high.max(r.y);
        }
        let mut before = 0usize;
        let mut crossing = 0usize;
        let mut last = f64::NEG_INFINITY;
        let mut first_y = f64::INFINITY;
        let mut last_y = f64::NEG_INFINITY;
        for r in &runs[..begin] {
            if r.right <= edge - 0.6 * em {
                before += 1;
                first_y = first_y.min(r.y);
                last_y = last_y.max(r.y);
                if r.y >= low - em && r.y <= high + em {
                    last = last.max(r.right);
                }
            } else if r.y >= low && r.y <= high {
                crossing += 1;
            }
        }
        if before < 2
            || first_y > high
            || last_y < low
            || !last.is_finite()
            || crossing > 1 + (end - begin) / 4
        {
            continue;
        }
        let has_body = runs[begin..end]
            .iter()
            .any(|r| r.y >= first_y - em && r.y <= last_y + em);
        if !has_body {
            continue;
        }
        let cut = f64::midpoint(last, edge);
        if cuts.iter().all(|&c| (c - cut).abs() >= 2.0 * em) {
            cuts.push(cut);
        }
    }
    cuts
}

fn reflect_runs(runs: &mut [LineRun]) {
    for r in runs {
        let left = r.left;
        r.left = -r.right;
        r.right = -left;
    }
}

fn assign_columns(runs: &mut [LineRun], em: f64, vertical: bool) {
    if vertical {
        for r in runs {
            r.column = r.row;
        }
        return;
    }
    let mut cuts = find_gutters(runs, em);
    if cuts.is_empty() && runs.len() >= 4 && runs[runs.len() - 1].left - runs[0].left >= 2.0 * em {
        reflect_runs(runs);
        cuts = find_gutters(runs, em);
        reflect_runs(runs);
        for c in &mut cuts {
            *c = -*c;
        }
    }
    runs.sort_by(|a, b| {
        a.band
            .cmp(&b.band)
            .then_with(|| a.column.cmp(&b.column))
            .then_with(|| a.begin.cmp(&b.begin))
    });
    if cuts.is_empty() {
        return;
    }
    let left = runs.iter().map(|r| r.left).fold(f64::INFINITY, f64::min);
    let right = runs
        .iter()
        .map(|r| r.right)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut band = 0usize;
    let mut i = 0;
    while i < runs.len() {
        let mut spans = false;
        let mut j = i;
        while j < runs.len() && runs[j].row == runs[i].row {
            for &cut in &cuts {
                if runs[j].left >= cut {
                    runs[j].column += 1;
                } else if runs[j].right > cut {
                    spans = true;
                }
            }
            j += 1;
        }
        if runs.len() > 1 && j == i + 1 && (i == 0 || j == runs.len()) {
            let gap = if i > 0 {
                runs[i].y - runs[i - 1].y
            } else {
                runs[j].y - runs[i].y
            };
            let center = (runs[i].left + runs[i].right - left - right) * 0.5;
            if gap > 2.5 * em || center.abs() < em {
                spans = true;
            }
        }
        if spans {
            band += 1;
        }
        for r in &mut runs[i..j] {
            r.band = band;
            if spans {
                r.column = usize::MAX;
            }
        }
        if spans {
            band += 1;
        }
        i = j;
    }
    runs.sort_by(|a, b| {
        a.band
            .cmp(&b.band)
            .then_with(|| a.column.cmp(&b.column))
            .then_with(|| a.begin.cmp(&b.begin))
    });
}

fn layout_sections(runs: &mut [LineRun], em: f64, vertical: bool) {
    if vertical || runs.len() < 9 {
        assign_columns(runs, em, vertical);
        return;
    }
    let left = runs.iter().map(|r| r.left).fold(f64::INFINITY, f64::min);
    let right = runs
        .iter()
        .map(|r| r.right)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut ahead = 0usize;
    for i in 1..runs.len() {
        if runs[i - 1].row == runs[i].row && (i == 1 || runs[i - 2].row != runs[i].row) {
            ahead += 1;
        }
    }
    let mut seen = 0usize;
    let mut start = 0usize;
    let mut i = 1usize;
    while i + 4 < runs.len() && ahead >= 2 {
        if runs[i - 1].row == runs[i].row && (i == 1 || runs[i - 2].row != runs[i].row) {
            ahead -= 1;
            seen += 1;
        }
        if seen >= 2
            && i - start >= 4
            && runs[i].row != runs[i - 1].row
            && runs[i].row != runs[i + 1].row
            && runs[i].right - runs[i].left >= 0.8 * (right - left)
        {
            assign_columns(&mut runs[start..i], em, false);
            runs[i].column = usize::MAX;
            start = i + 1;
            seen = 0;
        }
        i += 1;
    }
    assign_columns(&mut runs[start..], em, false);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BidiClass {
    Neutral,
    Ltr,
    Rtl,
    Number,
}

fn word_bidi_class(text: &str, region: &TextRegion) -> BidiClass {
    let mut depth = 0usize;
    let mut result = BidiClass::Neutral;
    let Some(slice) = text.get(region.start..region.end) else {
        return result;
    };
    for ch in slice.chars().take(64) {
        let code = ch as u32;
        if matches!(code, 0x2066..=0x2068) {
            depth += 1;
            continue;
        }
        if code == 0x2069 {
            depth = depth.saturating_sub(1);
            continue;
        }
        if depth == 0 {
            if is_rtl_strong(ch) {
                return BidiClass::Rtl;
            }
            if is_ltr_strong(ch) {
                return BidiClass::Ltr;
            }
            if is_bidi_number(ch) {
                result = BidiClass::Number;
            }
        }
    }
    result
}

fn is_rtl_strong(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0590..=0x08FF
            | 0x200F
            | 0xFB1D..=0xFDFF
            | 0xFE70..=0xFEFC
            | 0x10800..=0x10FFF
            | 0x1E800..=0x1EEFF
    )
}

fn is_ltr_strong(ch: char) -> bool {
    ch.is_alphabetic() && !is_rtl_strong(ch)
}

fn is_bidi_number(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0030..=0x0039 | 0x0660..=0x0669 | 0x06F0..=0x06F9 | 0x066B..=0x066C
    )
}

fn reorder_line(row: &mut [ReadingItem], kinds: &mut [BidiClass], rtl: bool) {
    let base = if rtl { BidiClass::Rtl } else { BidiClass::Ltr };
    let mut i = 0;
    while i < row.len() {
        let mut j = i + 1;
        if kinds[row[i].word] != BidiClass::Neutral {
            i = j;
            continue;
        }
        while j < row.len() && kinds[row[j].word] == BidiClass::Neutral {
            j += 1;
        }
        let before = if i > 0 { kinds[row[i - 1].word] } else { base };
        let after = if j < row.len() {
            kinds[row[j].word]
        } else {
            base
        };
        let resolved = if before == after { before } else { base };
        for item in &mut row[i..j] {
            kinds[item.word] = resolved;
        }
        i = j;
    }

    let mut i = 0;
    while i < row.len() {
        let mut j = i + 1;
        if kinds[row[i].word] == base {
            i = j;
            continue;
        }
        let mut letters = kinds[row[i].word] != BidiClass::Number;
        while j < row.len() && kinds[row[j].word] != base {
            if kinds[row[j].word] != BidiClass::Number {
                letters = true;
            }
            j += 1;
        }
        if !rtl && !letters {
            i = j;
            continue;
        }
        reverse_words(&mut row[i..j]);
        if !rtl {
            let mut a = i;
            while a < j {
                let mut b = a + 1;
                if kinds[row[a].word] != BidiClass::Number {
                    a = b;
                    continue;
                }
                while b < j && kinds[row[b].word] == BidiClass::Number {
                    b += 1;
                }
                reverse_words(&mut row[a..b]);
                a = b;
            }
        }
        i = j;
    }
}

fn reverse_words(slice: &mut [ReadingItem]) {
    let mut a = 0;
    let mut b = slice.len();
    while b - a > 1 {
        b -= 1;
        let tmp = slice[a].word;
        slice[a].word = slice[b].word;
        slice[b].word = tmp;
        a += 1;
    }
}
