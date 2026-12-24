// SPDX-License-Identifier: MIT

//! Text segmentation (UAX #29 / UAX #14), BiDi (UAX #9 + mirroring), OpenType
//! shaping (horizontal & vertical `vert`/`vrt2` via `harfrust` and `skrifa`),
//! font sets with variable axes, color glyphs, outlines, and TeX-pattern
//! hyphenation mirroring `include/exr/text.h`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::source::read_file_limited;
use exreader_core::text::Direction;
use harfrust::{ShaperData, ShaperInstance, UnicodeBuffer};
use skrifa::color::ColorGlyphFormat;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef as SkrifaFontRef, GlyphId, MetadataProvider, Tag};
use swash::scale::{ScaleContext, StrikeWith};
use unicode_bidi::{BidiInfo, Level};
use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

use crate::graphics::PathSegment;
use exreader_core::bitmap::Bitmap;

/// Pack a 4-byte OpenType tag (`EXR_TAG`).
pub const fn ot_tag(a: u8, b: u8, c: u8, d: u8) -> u32 {
    ((a as u32) << 24) | ((b as u32) << 16) | ((c as u32) << 8) | (d as u32)
}

/// Unpack a `u32` OpenType tag to 4 ASCII bytes.
pub const fn ot_tag_bytes(tag: u32) -> [u8; 4] {
    tag.to_be_bytes()
}

/// Grapheme cluster boundary (`EXR_BOUNDARY_GRAPHEME`).
pub const BOUNDARY_GRAPHEME: u8 = 1;
/// Line break opportunity (`EXR_BOUNDARY_LINE`).
pub const BOUNDARY_LINE: u8 = 2;
/// Mandatory line break (`EXR_BOUNDARY_MANDATORY`).
pub const BOUNDARY_MANDATORY: u8 = 4;
/// Non-breaking glue boundary (`EXR_BOUNDARY_GLUE`).
pub const BOUNDARY_GLUE: u8 = 8;

/// Bold glyph style flag (`EXR_GLYPH_BOLD`).
pub const GLYPH_BOLD: u32 = 1;
/// Italic glyph style flag (`EXR_GLYPH_ITALIC`).
pub const GLYPH_ITALIC: u32 = 2;
/// Hidden (non-painted) glyph flag (`EXR_GLYPH_HIDDEN`).
pub const GLYPH_HIDDEN: u32 = 4;
/// Missing glyph fallback flag (`EXR_GLYPH_MISSING`).
pub const GLYPH_MISSING: u32 = 8;
/// Shaped OpenType glyph flag (`EXR_GLYPH_SHAPED`).
pub const GLYPH_SHAPED: u32 = 16;
/// Underline decoration flag (`EXR_GLYPH_UNDERLINE`).
pub const GLYPH_UNDERLINE: u32 = 32;
/// Strikethrough decoration flag (`EXR_GLYPH_STRIKE`).
pub const GLYPH_STRIKE: u32 = 64;
/// Vertical progression flag (`EXR_GLYPH_VERTICAL`).
pub const GLYPH_VERTICAL: u32 = 128;
/// Sideways clockwise-90° rotation flag in vertical text (`EXR_GLYPH_SIDEWAYS`).
pub const GLYPH_SIDEWAYS: u32 = 256;
/// Generated glyph (e.g. automatic hyphen) flag (`EXR_GLYPH_GENERATED`).
pub const GLYPH_GENERATED: u32 = 2_048;
/// Tate-chu-yoko combined horizontal-in-vertical block flag (`EXR_GLYPH_COMBINED`).
pub const GLYPH_COMBINED: u32 = 16_384;

/// Maximum faces inside one [`FontSet`].
pub const MAX_FONT_FACES: usize = 32;
/// Maximum copied font bytes in `FontSet::create` (128 MiB).
pub const MAX_FONT_BYTES: usize = 128 * 1024 * 1024;
/// Maximum copied font bytes in manager-built [`FontSet`] (256 MiB).
pub const MAX_MANAGED_FONT_BYTES: usize = 256 * 1024 * 1024;
/// Maximum variation axes per face.
pub const MAX_FONT_AXES: usize = 64;
/// Maximum variation coordinate assignments.
pub const MAX_FONT_COORDS: usize = 2_048;
/// Maximum shaping cache entries per font set.
const MAX_SHAPE_CACHE_ENTRIES: usize = 2_048;
/// Maximum run bytes cached in the shaping cache.
const MAX_SHAPE_CACHE_RUN_BYTES: usize = 256;

/// CSS writing mode (`exr_writing_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum WritingMode {
    /// Horizontal lines progressing top-to-bottom.
    #[default]
    HorizontalTb = 0,
    /// Vertical lines progressing right-to-left.
    VerticalRl = 1,
    /// Vertical lines progressing left-to-right.
    VerticalLr = 2,
}

impl WritingMode {
    /// Returns `true` for vertical writing modes.
    pub const fn is_vertical(self) -> bool {
        !matches!(self, Self::HorizontalTb)
    }
}

/// CSS text orientation in vertical writing modes (`exr_text_orientation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum TextOrientation {
    /// UAX #50-inspired mixed upright/sideways orientation.
    #[default]
    Mixed = 0,
    /// Force upright glyph orientation.
    Upright = 1,
    /// Force clockwise-90° sideways orientation.
    Sideways = 2,
}

/// BiDi scalar entry (`exr_bidi_scalar`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BidiScalar {
    /// UTF-8 byte start offset in the analyzed string.
    pub start: usize,
    /// UTF-8 byte exclusive end offset.
    pub end: usize,
    /// Unicode scalar value.
    pub codepoint: u32,
    /// Resolved UAX #9 embedding level (`u32::MAX` for X9-removed controls).
    pub level: u32,
}

/// Result of UAX #9 paragraph analysis (`exr_bidi`).
#[derive(Debug, Clone)]
pub struct BidiAnalysis {
    scalars: Vec<BidiScalar>,
    base_levels: Vec<u32>,
}

impl BidiAnalysis {
    /// Analyze UTF-8 text using Unicode Bidirectional Algorithm (UAX #9).
    pub fn analyze(text: &str, direction: Direction) -> Result<Self> {
        let scalar_count = text.chars().count();
        if scalar_count > Limits::MAX_ITEMS {
            return Err(Error::limit("BiDi input exceeds 4M scalars"));
        }
        let default_level = match direction {
            Direction::Auto => None,
            Direction::Ltr => Some(Level::ltr()),
            Direction::Rtl => Some(Level::rtl()),
        };
        let info = BidiInfo::new(text, default_level);
        let mut scalars = Vec::with_capacity(scalar_count);
        let mut base_levels = Vec::with_capacity(scalar_count);
        let mut byte_idx = 0usize;
        for (start, ch) in text.char_indices() {
            let cp = ch as u32;
            let level = if is_bidi_x9_control(cp) {
                u32::MAX
            } else {
                u32::from(
                    info.levels
                        .get(start)
                        .map_or(0, unicode_bidi::Level::number),
                )
            };
            let para_level = info
                .paragraphs
                .iter()
                .find(|p| start >= p.range.start && start < p.range.end)
                .map_or(0, |p| u32::from(p.level.number()));
            scalars.push(BidiScalar {
                start,
                end: start + ch.len_utf8(),
                codepoint: cp,
                level,
            });
            base_levels.push(para_level);
            byte_idx = start + ch.len_utf8();
        }
        let _ = byte_idx;
        Ok(Self {
            scalars,
            base_levels,
        })
    }

    /// Borrow resolved scalars.
    pub fn scalars(&self) -> &[BidiScalar] {
        &self.scalars
    }

    /// Return the paragraph embedding base level for `scalar_index` (`u32::MAX` if out of range).
    pub fn base_level(&self, scalar_index: usize) -> u32 {
        self.base_levels
            .get(scalar_index)
            .copied()
            .unwrap_or(u32::MAX)
    }

    /// Reorder scalar slice `[first, first + count)` into visual left-to-right indices,
    /// excluding X9-removed format controls (`exr_bidi_reorder`).
    pub fn reorder(&self, first: usize, count: usize) -> Result<Vec<usize>> {
        let end = first
            .checked_add(count)
            .ok_or_else(|| Error::argument("BiDi reorder range overflow"))?;
        if end > self.scalars.len() {
            return Err(Error::argument("BiDi reorder range out of bounds"));
        }
        let mut order: Vec<usize> = (first..end)
            .filter(|&i| self.scalars[i].level != u32::MAX)
            .collect();
        if order.is_empty() {
            return Ok(order);
        }
        // UAX #9 rule L2: reverse contiguous sequences from highest level down to lowest odd level.
        let mut max_level = 0u32;
        let mut min_odd = u32::MAX;
        for &idx in &order {
            let lv = self.scalars[idx].level;
            if lv > max_level {
                max_level = lv;
            }
            if (lv & 1) == 1 && lv < min_odd {
                min_odd = lv;
            }
        }
        if min_odd == u32::MAX {
            return Ok(order);
        }
        let mut lv = max_level;
        while lv >= min_odd {
            let mut i = 0usize;
            while i < order.len() {
                if self.scalars[order[i]].level >= lv {
                    let start = i;
                    while i < order.len() && self.scalars[order[i]].level >= lv {
                        i += 1;
                    }
                    order[start..i].reverse();
                } else {
                    i += 1;
                }
            }
            if lv == 0 {
                break;
            }
            lv -= 1;
        }
        Ok(order)
    }
}

fn is_bidi_x9_control(cp: u32) -> bool {
    matches!(
        cp,
        0x202a..=0x202e | 0x200e | 0x200f | 0x061c | 0x2066..=0x2069
    )
}

/// Return the Unicode `Bidi_Mirroring_Glyph` for `codepoint` (`exr_bidi_mirror`).
pub fn bidi_mirror(codepoint: u32) -> u32 {
    match codepoint {
        0x0028 => 0x0029,
        0x0029 => 0x0028,
        0x003c => 0x003e,
        0x003e => 0x003c,
        0x005b => 0x005d,
        0x005d => 0x005b,
        0x007b => 0x007d,
        0x007d => 0x007b,
        0x00ab => 0x00bb,
        0x00bb => 0x00ab,
        0x2039 => 0x203a,
        0x203a => 0x2039,
        0x2045 => 0x2046,
        0x2046 => 0x2045,
        0x207d => 0x207e,
        0x207e => 0x207d,
        0x208d => 0x208e,
        0x208e => 0x208d,
        0x2208 => 0x220b,
        0x220b => 0x2208,
        0x2264 => 0x2265,
        0x2265 => 0x2264,
        0x226a => 0x226b,
        0x226b => 0x226a,
        0x2282 => 0x2283,
        0x2283 => 0x2282,
        0x2286 => 0x2287,
        0x2287 => 0x2286,
        0x27e6 => 0x27e7,
        0x27e7 => 0x27e6,
        0x27e8 => 0x27e9,
        0x27e9 => 0x27e8,
        0x27ea => 0x27eb,
        0x27eb => 0x27ea,
        0x2983 => 0x2984,
        0x2984 => 0x2983,
        0x3008 => 0x3009,
        0x3009 => 0x3008,
        0x300a => 0x300b,
        0x300b => 0x300a,
        0x300c => 0x300d,
        0x300d => 0x300c,
        0x300e => 0x300f,
        0x300f => 0x300e,
        0x3010 => 0x3011,
        0x3011 => 0x3010,
        0x3014 => 0x3015,
        0x3015 => 0x3014,
        0x3016 => 0x3017,
        0x3017 => 0x3016,
        0x3018 => 0x3019,
        0x3019 => 0x3018,
        0x301a => 0x301b,
        0x301b => 0x301a,
        0xff08 => 0xff09,
        0xff09 => 0xff08,
        0xff1c => 0xff1e,
        0xff1e => 0xff1c,
        0xff3b => 0xff3d,
        0xff3d => 0xff3b,
        0xff5b => 0xff5d,
        0xff5d => 0xff5b,
        0xff5f => 0xff60,
        0xff60 => 0xff5f,
        0xff62 => 0xff63,
        0xff63 => 0xff62,
        other => other,
    }
}

/// Analyze UTF-8 text for UAX #29 grapheme boundaries and UAX #14 line breaks (`exr_text_analyze`).
///
/// Returns `text.len() + 1` bytes indexed by UTF-8 byte offset.
pub fn text_analyze(text: &str) -> Result<Vec<u8>> {
    if text.len() > Limits::MAX_TEXT {
        return Err(Error::limit("Text analysis input exceeds 64 MiB"));
    }
    let mut out = vec![0u8; text.len() + 1];
    out[0] |= BOUNDARY_GRAPHEME;
    for (idx, _) in text.grapheme_indices(true) {
        out[idx] |= BOUNDARY_GRAPHEME;
    }
    out[text.len()] |= BOUNDARY_GRAPHEME | BOUNDARY_LINE | BOUNDARY_MANDATORY;

    for (idx, opp) in linebreaks(text) {
        if idx < out.len() && (out[idx] & BOUNDARY_GRAPHEME) != 0 {
            out[idx] |= BOUNDARY_LINE;
            if opp == BreakOpportunity::Mandatory {
                out[idx] |= BOUNDARY_MANDATORY;
            }
        }
    }
    // Mark non-breaking glue characters so emergency wrapping respects them.
    for (idx, ch) in text.char_indices() {
        if matches!(
            ch,
            '\u{00a0}' | '\u{202f}' | '\u{2060}' | '\u{feff}' | '\u{200d}'
        ) {
            let end = idx + ch.len_utf8();
            if idx < out.len() {
                out[idx] |= BOUNDARY_GLUE;
            }
            if end < out.len() {
                out[end] |= BOUNDARY_GLUE;
            }
        }
    }
    Ok(out)
}

/// Return `true` if `ch` should remain upright under `text-orientation: mixed`.
pub fn is_vertical_upright_default(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x11ff
            | 0x2010..=0x2016
            | 0x2026
            | 0x203b
            | 0x2190..=0x21ff
            | 0x2460..=0x24ff
            | 0x25a0..=0x25ff
            | 0x2600..=0x27bf
            | 0x2e80..=0x3007
            | 0x300c..=0x300f
            | 0x3012..=0x3013
            | 0x3020..=0x30ff
            | 0x3100..=0x31ff
            | 0x3200..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xa960..=0xa97f
            | 0xac00..=0xd7ff
            | 0xf900..=0xfaff
            | 0xfe10..=0xfe1f
            | 0xfe30..=0xfe4f
            | 0xfe50..=0xfe6f
            | 0xff01..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f000..=0x1fbff
            | 0x20000..=0x3347f
    )
}

/// Return `true` when `ch` is prohibited at the start of a CJK line (kinsoku shori).
pub fn is_kinsoku_no_start(ch: char) -> bool {
    matches!(
        ch,
        '、' | '。'
            | '，'
            | '．'
            | '・'
            | '：'
            | '；'
            | '？'
            | '！'
            | '）'
            | '］'
            | '｝'
            | '〉'
            | '》'
            | '」'
            | '』'
            | '】'
            | '〕'
            | '〗'
            | 'ー'
            | '々'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
    )
}

/// Return `true` when `ch` is prohibited at the end of a CJK line (kinsoku shori).
pub fn is_kinsoku_no_end(ch: char) -> bool {
    matches!(
        ch,
        '（' | '［' | '｛' | '〈' | '《' | '「' | '『' | '【' | '〔' | '〖' | '‘' | '“'
    )
}

/// Encoded font bytes input (`exr_font_input`).
#[derive(Debug, Clone)]
pub struct FontInput {
    /// Raw SFNT/TTC bytes.
    pub data: Arc<Vec<u8>>,
    /// Zero-based face index within a TTC/OTC collection.
    pub face_index: u32,
}

impl FontInput {
    /// Create a font input from owned bytes.
    pub fn from_vec(data: Vec<u8>, face_index: u32) -> Self {
        Self {
            data: Arc::new(data),
            face_index,
        }
    }
}

/// Hidden variation axis flag (`EXR_FONT_AXIS_HIDDEN`).
pub const FONT_AXIS_HIDDEN: u32 = 1;

/// Variable font axis descriptor (`exr_font_axis`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontAxis {
    /// OpenType 4-byte axis tag (`ot_tag`).
    pub tag: u32,
    /// Bitmask of `FONT_AXIS_*` flags.
    pub flags: u32,
    /// Minimum design-space value.
    pub minimum: f64,
    /// Default design-space value.
    pub initial: f64,
    /// Maximum design-space value.
    pub maximum: f64,
    /// Effective value on this immutable font instance.
    pub value: f64,
}

/// Sparse design-space axis coordinate assignment (`exr_font_coordinate`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontCoordinate {
    /// Zero-based face index inside the font set.
    pub font_index: usize,
    /// OpenType 4-byte axis tag.
    pub tag: u32,
    /// Requested design-space value.
    pub value: f64,
}

/// Intrinsic color source kind (`EXR_FONT_COLOR_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum FontColorKind {
    /// No intrinsic color representation.
    #[default]
    None = 0,
    /// COLR v0 layered glyphs.
    ColrV0 = 1,
    /// COLR v1 paint graph.
    ColrV1 = 2,
    /// Embedded SVG glyph table.
    Svg = 3,
}

/// Intrinsic color metadata for one glyph (`exr_font_color_info`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FontColorInfo {
    /// Color format kind.
    pub kind: FontColorKind,
    /// True when COLR v1 uses variable deltas.
    pub variable: bool,
    /// Clip box in 1000-em y-up coordinates when declared.
    pub clip_box: Option<[f32; 4]>,
}

/// One COLR v0 layer in back-to-front order (`exr_font_color_layer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontColorLayer {
    /// Face-local glyph ID.
    pub glyph: u32,
    /// Straight `0xRRGGBBAA` color.
    pub color: u32,
}

/// Outline-overlay flag for sbix/CBDT glyph images (`EXR_GLYPH_IMAGE_OUTLINE_OVERLAY`).
pub const GLYPH_IMAGE_OUTLINE_OVERLAY: u32 = 1;

/// Embedded bitmap glyph image (`exr_glyph_image`).
#[derive(Debug, Clone)]
pub struct GlyphImage {
    /// Straight RGBA8 bitmap.
    pub bitmap: Bitmap,
    /// Left offset relative to glyph origin (x right).
    pub left: f32,
    /// Top offset relative to glyph origin (y down).
    pub top: f32,
    /// Pixel-to-layout scale factor.
    pub scale: f32,
    /// Flags (`GLYPH_IMAGE_OUTLINE_OVERLAY`).
    pub flags: u32,
}

/// Cumulative font cache statistics (`exr_font_cache_stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FontCacheStats {
    /// Eligible glyph bitmap lookups.
    pub glyph_requests: u64,
    /// Glyph cache hits.
    pub glyph_hits: u64,
    /// Glyph cache misses.
    pub glyph_misses: u64,
    /// Eligible shaping cache lookups.
    pub shaping_requests: u64,
    /// Shaping cache hits.
    pub shaping_hits: u64,
    /// Shaping cache misses.
    pub shaping_misses: u64,
    /// Glyph cache evictions.
    pub glyph_evictions: u64,
    /// Shaping cache evictions.
    pub shaping_evictions: u64,
    /// Shaping calls bypassing cache (long runs, custom features, control callbacks).
    pub shaping_bypasses: u64,
}

/// OpenType feature override (`exr_shape_feature`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShapeFeature {
    /// 4-byte OpenType tag.
    pub tag: u32,
    /// Feature value (0 disables, 1+ enables/selects alternate).
    pub value: u32,
}

/// Shaping configuration (`exr_shape_options`).
#[derive(Clone, Default)]
pub struct ShapeOptions<'a> {
    /// Font size in pixels.
    pub font_size: f32,
    /// Style flags (`GLYPH_BOLD`, `GLYPH_ITALIC`, etc.).
    pub style_flags: u32,
    /// Run direction.
    pub direction: Direction,
    /// OpenType script tag (0 = auto-detect).
    pub script: u32,
    /// OpenType language tag (0 = default).
    pub language: u32,
    /// Optional feature overrides.
    pub features: &'a [ShapeFeature],
    /// Adjacent preceding non-transparent scalar (0 if boundary).
    pub context_before: u32,
    /// Adjacent following non-transparent scalar (0 if boundary).
    pub context_after: u32,
    /// Optional cancellation/progress control.
    pub control: Option<&'a Control<'a>>,
}

impl ShapeOptions<'_> {
    /// Default shaping options for a given pixel font size (`exr_shape_defaults`).
    pub fn new(font_size: f32) -> Self {
        Self {
            font_size,
            ..Self::default()
        }
    }
}

/// One shaped glyph in logical output order (`exr_shaped_glyph`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapedGlyph {
    /// Cluster byte start offset inside the shaped UTF-8 slice.
    pub start: usize,
    /// Cluster byte exclusive end offset.
    pub end: usize,
    /// Face-local glyph ID.
    pub glyph: u32,
    /// Horizontal advance in pixels (right positive).
    pub advance_x: f32,
    /// Vertical advance in pixels (y up; negative moves down the page).
    pub advance_y: f32,
    /// Horizontal offset in pixels (right positive).
    pub offset_x: f32,
    /// Vertical offset in pixels (y up).
    pub offset_y: f32,
    /// Bitmask of `GLYPH_*` flags.
    pub flags: u32,
}

/// Positioned glyph emitted by layout (`exr_glyph`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    /// Source UTF-8 byte start offset in document text.
    pub start: usize,
    /// Source UTF-8 byte exclusive end offset.
    pub end: usize,
    /// Original Unicode scalar value.
    pub codepoint: u32,
    /// Face-local glyph ID.
    pub glyph: u32,
    /// Horizontal pen origin in page coordinates (y down).
    pub x: f32,
    /// Vertical baseline (horizontal text) or top pen origin (vertical text) in page coords.
    pub baseline: f32,
    /// Advance along the inline progression axis (positive).
    pub advance: f32,
    /// Font size in pixels.
    pub size: f32,
    /// Zero-based page index.
    pub page: usize,
    /// Owning DOM node index (or block ID in edit reflow).
    pub node: usize,
    /// Straight `0xRRGGBBAA` color.
    pub color: u32,
    /// Bitmask of `GLYPH_*` flags.
    pub flags: u32,
    /// Inline-axis clip start.
    pub clip_left: f32,
    /// Inline-axis clip end.
    pub clip_right: f32,
    /// Line box height (or column width in vertical mode).
    pub line_height: f32,
    /// Source UTF-8 byte start of the owning grapheme cluster.
    pub cluster_start: usize,
    /// Source UTF-8 byte exclusive end of the owning grapheme cluster.
    pub cluster_end: usize,
    /// Source `BOUNDARY_*` flags (zero after first glyph of a cluster).
    pub boundaries: u32,
    /// Index into the layout's effective [`FontSet`].
    pub font_index: usize,
    /// Shaped horizontal offset (x right).
    pub offset_x: f32,
    /// Shaped vertical offset (y up relative to baseline).
    pub offset_y: f32,
    /// Resolved UAX #9 embedding level (odd = RTL).
    pub bidi_level: u32,
}

/// Affine matrix mapping a 1000-em y-up outline to physical page coordinates (`exr_glyph_matrix`).
///
/// Order is `[a, b, c, d, e, f]` representing `(a*x + c*y + e, b*x + d*y + f)`.
pub fn glyph_matrix(g: &Glyph) -> Result<[f64; 6]> {
    let allowed = 511u32 | GLYPH_GENERATED | GLYPH_COMBINED;
    if !g.x.is_finite()
        || !g.baseline.is_finite()
        || !g.offset_x.is_finite()
        || !g.offset_y.is_finite()
        || !g.size.is_finite()
        || g.size < 0.0
        || g.size > 4_096.0
        || (g.flags & !allowed) != 0
        || ((g.flags & GLYPH_SIDEWAYS) != 0 && (g.flags & GLYPH_VERTICAL) == 0)
    {
        return Err(Error::argument("Invalid glyph transformation input"));
    }
    let scale = f64::from(g.size) / 1_000.0;
    if (g.flags & GLYPH_SIDEWAYS) != 0 {
        Ok([
            0.0,
            scale,
            scale,
            0.0,
            f64::from(g.x) + f64::from(g.offset_y),
            f64::from(g.baseline) + f64::from(g.offset_x),
        ])
    } else {
        Ok([
            scale,
            0.0,
            0.0,
            -scale,
            f64::from(g.x) + f64::from(g.offset_x),
            f64::from(g.baseline) - f64::from(g.offset_y),
        ])
    }
}

/// Resolved face metrics cached per face instance.
#[derive(Debug, Clone, Copy)]
pub struct FaceMetrics {
    /// Font design units per em.
    pub units_per_em: f32,
    /// Typographic ascent in normalized em units (positive up).
    pub ascent_em: f32,
    /// Typographic descent in normalized em units (negative down).
    pub descent_em: f32,
    /// Line gap in normalized em units.
    pub line_gap_em: f32,
    /// Underline position in normalized em units (negative below baseline).
    pub underline_pos_em: f32,
    /// Underline thickness in normalized em units.
    pub underline_thickness_em: f32,
    /// Strikeout position in normalized em units (positive above baseline).
    pub strike_pos_em: f32,
    /// Strikeout thickness in normalized em units.
    pub strike_thickness_em: f32,
    /// Default weight class (`100..=900`).
    pub weight: u16,
    /// True when the face itself is italic or oblique.
    pub is_italic: bool,
}

#[derive(Clone)]
struct FontFace {
    input: FontInput,
    glyph_only: bool,
    axes: Vec<FontAxis>,
    norm_coords: Vec<i16>,
    var_settings: Vec<(Tag, f32)>,
    metrics: FaceMetrics,
    family: String,
    is_color: bool,
}

#[derive(Hash, PartialEq, Eq)]
struct ShapeCacheKey {
    face_index: usize,
    text: String,
    font_size_bits: u32,
    direction: u8,
    script: u32,
    language: u32,
    vertical: bool,
    context_before: u32,
    context_after: u32,
}

#[derive(Default)]
struct FontCaches {
    stats: FontCacheStats,
    shape_cache: HashMap<ShapeCacheKey, Vec<ShapedGlyph>>,
}

/// Immutable ordered fallback font list mirroring `exr_font`.
///
/// Uses `harfrust`, `skrifa`, and `swash` with pure-Rust safe execution and zero
/// hidden system font lookups. Can also materialize a `cosmic_text::FontSystem`
/// backed strictly by these faces.
pub struct FontSet {
    faces: Vec<FontFace>,
    caches: Mutex<FontCaches>,
}

impl std::fmt::Debug for FontSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontSet")
            .field("face_count", &self.faces.len())
            .finish_non_exhaustive()
    }
}

impl FontSet {
    /// Open a single font file from disk (`exr_font_open`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = read_file_limited(path, MAX_FONT_BYTES as u64)?;
        Self::create(&[FontInput::from_vec(bytes, 0)])
    }

    /// Build a Unicode fallback font set (`1..=32` faces, `<= 128 MiB`, `exr_font_create`).
    pub fn create(inputs: &[FontInput]) -> Result<Self> {
        Self::create_inner(inputs, false, &[], MAX_FONT_BYTES)
    }

    /// Build a font set allowing faces without a Unicode cmap (`exr_font_create_glyphs`).
    pub fn create_glyphs(inputs: &[FontInput]) -> Result<Self> {
        Self::create_inner(inputs, true, &[], MAX_FONT_BYTES)
    }

    /// Build a variable font set with sparse design-space coordinates (`exr_font_create_variable`).
    pub fn create_variable(inputs: &[FontInput], coords: &[FontCoordinate]) -> Result<Self> {
        Self::create_inner(inputs, false, coords, MAX_FONT_BYTES)
    }

    /// Build a manager-created font set with the managed 256 MiB input budget.
    pub(crate) fn create_managed(inputs: &[FontInput]) -> Result<Self> {
        Self::create_inner(inputs, false, &[], MAX_MANAGED_FONT_BYTES)
    }

    /// Clone this font set while appending additional embedded `@font-face` inputs
    /// (up to `MAX_FONT_FACES` / `MAX_MANAGED_FONT_BYTES`).
    pub fn with_extra_faces(&self, extras: &[FontInput]) -> Result<Self> {
        let mut combined: Vec<FontInput> = extras.to_vec();
        for f in &self.faces {
            if combined.len() >= MAX_FONT_FACES {
                break;
            }
            combined.push(f.input.clone());
        }
        Self::create_inner(&combined, false, &[], MAX_MANAGED_FONT_BYTES)
    }

    fn create_inner(
        inputs: &[FontInput],
        allow_glyph_only: bool,
        coords: &[FontCoordinate],
        byte_budget: usize,
    ) -> Result<Self> {
        if inputs.is_empty() || inputs.len() > MAX_FONT_FACES {
            return Err(Error::argument("Font set requires 1..=32 faces"));
        }
        if coords.len() > MAX_FONT_COORDS {
            return Err(Error::limit("Variable font coordinate limit exceeded"));
        }
        let mut total_bytes = 0usize;
        for input in inputs {
            if input.data.is_empty() {
                return Err(Error::new(
                    exreader_core::error::Status::Font,
                    "Empty font bytes",
                ));
            }
            if input.data.len() > byte_budget.saturating_sub(total_bytes) {
                return Err(Error::limit("Font set exceeds byte budget"));
            }
            total_bytes += input.data.len();
        }
        // Validate coordinate references before constructing faces.
        let mut per_face: Vec<BTreeMap<u32, f64>> = vec![BTreeMap::new(); inputs.len()];
        for c in coords {
            if c.font_index >= inputs.len() || !c.value.is_finite() {
                return Err(Error::argument("Invalid variable font coordinate"));
            }
            if per_face[c.font_index].insert(c.tag, c.value).is_some() {
                return Err(Error::argument("Duplicate variable font axis coordinate"));
            }
        }

        let mut faces = Vec::with_capacity(inputs.len());
        for (idx, input) in inputs.iter().enumerate() {
            let font_ref = SkrifaFontRef::from_index(input.data.as_slice(), input.face_index)
                .map_err(|e| {
                    Error::new(
                        exreader_core::error::Status::Font,
                        format!("Invalid font face {idx}: {e}"),
                    )
                })?;
            let has_unicode_cmap = font_ref.charmap().mappings().next().is_some();
            if !allow_glyph_only && !has_unicode_cmap {
                return Err(Error::new(
                    exreader_core::error::Status::Font,
                    "Font face lacks a Unicode charmap",
                ));
            }
            let raw_axes = font_ref.axes();
            if raw_axes.len() > MAX_FONT_AXES {
                return Err(Error::limit("Font face exceeds 64 variation axes"));
            }
            let mut axes = Vec::with_capacity(raw_axes.len());
            let mut var_settings = Vec::new();
            let mut assigned = per_face[idx].clone();
            for axis in raw_axes.iter() {
                let tag_u32 = u32::from_be_bytes(axis.tag().into_bytes());
                let min = f64::from(axis.min_value());
                let init = f64::from(axis.default_value());
                let max = f64::from(axis.max_value());
                let val = if let Some(req) = assigned.remove(&tag_u32) {
                    if req < min || req > max {
                        return Err(Error::argument("Variable font coordinate out of range"));
                    }
                    // Round to 16.16 fixed-point precision matching OpenType fvar.
                    (req * 65_536.0).round() / 65_536.0
                } else {
                    init
                };
                if (val - init).abs() > 1e-6 {
                    var_settings.push((axis.tag(), val as f32));
                }
                axes.push(FontAxis {
                    tag: tag_u32,
                    flags: u32::from(axis.is_hidden()),
                    minimum: min,
                    initial: init,
                    maximum: max,
                    value: val,
                });
            }
            if !assigned.is_empty() {
                return Err(Error::argument("Unknown variable font axis tag"));
            }
            let loc = raw_axes.location(var_settings.iter().copied());
            let norm_coords: Vec<i16> = loc
                .coords()
                .iter()
                .map(|c| skrifa::raw::types::F2Dot14::to_bits(*c))
                .collect();
            let sk_metrics = font_ref.metrics(Size::unscaled(), LocationRef::new(loc.coords()));
            let upem = f32::from(sk_metrics.units_per_em.max(1));
            let os2 = font_ref.os2().ok();
            let weight = os2
                .as_ref()
                .map_or(400, skrifa::raw::TableRef::us_weight_class);
            let is_italic = sk_metrics.italic_angle.abs() > 0.01
                || os2.as_ref().is_some_and(|t| {
                    let flags = t.fs_selection().bits();
                    (flags & 0x0001) != 0 || (flags & 0x0200) != 0
                });
            let (u_pos, u_thk) = sk_metrics.underline.map_or((-0.1, 0.05), |d| {
                (d.offset / upem, (d.thickness / upem).max(0.02))
            });
            let (s_pos, s_thk) = sk_metrics.strikeout.map_or((0.3, u_thk), |d| {
                (d.offset / upem, (d.thickness / upem).max(0.02))
            });
            let ascent_em = if sk_metrics.ascent == 0.0 {
                0.8
            } else {
                sk_metrics.ascent / upem
            };
            let descent_em = if sk_metrics.descent == 0.0 {
                -0.2
            } else {
                sk_metrics.descent / upem
            };
            let metrics = FaceMetrics {
                units_per_em: upem,
                ascent_em,
                descent_em,
                line_gap_em: (sk_metrics.leading / upem).max(0.0),
                underline_pos_em: u_pos,
                underline_thickness_em: u_thk,
                strike_pos_em: s_pos,
                strike_thickness_em: s_thk,
                weight,
                is_italic,
            };
            let family = read_face_family(&font_ref).unwrap_or_default();
            let is_color = font_ref.colr().is_ok()
                || font_ref.cbdt().is_ok()
                || font_ref.sbix().is_ok()
                || font_ref.svg().is_ok();
            faces.push(FontFace {
                input: input.clone(),
                glyph_only: !has_unicode_cmap,
                axes,
                norm_coords,
                var_settings,
                metrics,
                family,
                is_color,
            });
        }
        Ok(Self {
            faces,
            caches: Mutex::new(FontCaches::default()),
        })
    }

    /// Number of faces in this set (`exr_font_count`).
    pub fn count(&self) -> usize {
        self.faces.len()
    }

    /// Borrow the raw encoded bytes and face index for `index` (`exr_font_source`).
    pub fn source(&self, index: usize) -> Result<&FontInput> {
        self.faces
            .get(index)
            .map(|f| &f.input)
            .ok_or_else(|| Error::argument("Font face index out of range"))
    }

    /// Borrow cached metrics for `index`.
    pub fn metrics(&self, index: usize) -> Result<FaceMetrics> {
        self.faces
            .get(index)
            .map(|f| f.metrics)
            .ok_or_else(|| Error::argument("Font face index out of range"))
    }

    /// Return the face's typographic family name (may be empty).
    pub fn family(&self, index: usize) -> Option<&str> {
        self.faces.get(index).map(|f| f.family.as_str())
    }

    /// Return normalized 2.14 variation coordinates for `index`.
    pub fn normalized_coords(&self, index: usize) -> Option<&[i16]> {
        self.faces.get(index).map(|f| f.norm_coords.as_slice())
    }

    /// Return variation axes for `index` (empty slice for static fonts, `exr_font_axes`).
    pub fn axes(&self, index: usize) -> Result<&[FontAxis]> {
        self.faces
            .get(index)
            .map(|f| f.axes.as_slice())
            .ok_or_else(|| Error::argument("Font face index out of range"))
    }

    /// Check Unicode cmap coverage on one face (`exr_font_has_glyph`).
    pub fn has_glyph(&self, index: usize, codepoint: u32) -> bool {
        let Some(face) = self.faces.get(index) else {
            return false;
        };
        if face.glyph_only {
            return false;
        }
        let Some(ch) = char::from_u32(codepoint) else {
            return false;
        };
        SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.face_index)
            .ok()
            .and_then(|f| f.charmap().map(ch))
            .is_some()
    }

    /// Resolve a Unicode scalar to `(font_index, glyph_id)` across the fallback list.
    pub fn map_fallback(&self, codepoint: u32) -> Option<(usize, u32)> {
        let ch = char::from_u32(codepoint)?;
        for (i, face) in self.faces.iter().enumerate() {
            if face.glyph_only {
                continue;
            }
            if let Ok(f) =
                SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.face_index)
                && let Some(gid) = f.charmap().map(ch)
                && gid.to_u32() != 0
            {
                return Some((i, gid.to_u32()));
            }
        }
        None
    }

    /// Resolve the best fallback face index for a scalar, preferring requested family/style hints.
    pub fn pick_face_for_char(
        &self,
        ch: char,
        preferred_families: &[&str],
        want_bold: bool,
        want_italic: bool,
    ) -> Option<usize> {
        let mut best: Option<(u32, usize)> = None;
        for (i, face) in self.faces.iter().enumerate() {
            if face.glyph_only {
                continue;
            }
            let Ok(f) =
                SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.face_index)
            else {
                continue;
            };
            if f.charmap().map(ch).is_none_or(|g| g.to_u32() == 0) {
                continue;
            }
            let fam_rank = if preferred_families.is_empty()
                || preferred_families
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&face.family))
            {
                0u32
            } else {
                1000
            };
            let target_w = if want_bold { 700u16 } else { 400u16 };
            let weight_diff = u32::from(face.metrics.weight.abs_diff(target_w));
            let italic_pen = if face.metrics.is_italic == want_italic {
                0
            } else {
                200
            };
            let score = fam_rank + italic_pen + weight_diff / 4 + i as u32;
            if best.is_none_or(|(bs, _)| score < bs) {
                best = Some((score, i));
            }
        }
        best.map(|(_, i)| i)
    }

    /// Return CPAL `(palette_count, entries_per_palette)` (`exr_font_color_palettes`).
    pub fn color_palettes(&self, index: usize) -> Result<(usize, usize)> {
        let face = self.source(index)?;
        let font_ref = SkrifaFontRef::from_index(face.data.as_slice(), face.face_index)
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let Ok(cpal) = font_ref.cpal() else {
            return Ok((0, 0));
        };
        Ok((
            usize::from(cpal.num_palettes()),
            usize::from(cpal.num_palette_entries()),
        ))
    }

    /// Query intrinsic color source metadata for one glyph (`exr_font_color_info_get`).
    pub fn color_info(&self, index: usize, glyph: u32) -> Result<FontColorInfo> {
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        let font_ref = SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.face_index)
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let gid = GlyphId::new(glyph);
        if let Some(cg) = font_ref
            .color_glyphs()
            .get_with_format(gid, ColorGlyphFormat::ColrV1)
        {
            let upem = face.metrics.units_per_em.max(1.0);
            let coords = font_ref.axes().location(face.var_settings.iter().copied());
            let clip_box = cg
                .bounding_box(&coords, Size::new(1_000.0))
                .map(|b| [b.x_min, b.y_min, b.x_max, b.y_max]);
            let variable = font_ref
                .colr()
                .is_ok_and(|c| c.item_variation_store().is_some())
                || upem <= 0.0;
            return Ok(FontColorInfo {
                kind: FontColorKind::ColrV1,
                variable,
                clip_box,
            });
        }
        if font_ref
            .color_glyphs()
            .get_with_format(gid, ColorGlyphFormat::ColrV0)
            .is_some()
        {
            return Ok(FontColorInfo {
                kind: FontColorKind::ColrV0,
                variable: false,
                clip_box: None,
            });
        }
        if let Ok(svg) = font_ref.svg()
            && svg.glyph_data(gid).ok().flatten().is_some()
        {
            return Ok(FontColorInfo {
                kind: FontColorKind::Svg,
                variable: false,
                clip_box: None,
            });
        }
        Ok(FontColorInfo::default())
    }

    /// Extract COLR v0 layers in back-to-front order (`exr_font_color_layers`).
    pub fn color_layers(
        &self,
        index: usize,
        glyph: u32,
        palette: usize,
        foreground: u32,
    ) -> Result<Vec<FontColorLayer>> {
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        let font_ref = SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.face_index)
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let (Ok(colr), Ok(cpal)) = (font_ref.colr(), font_ref.cpal()) else {
            return Ok(Vec::new());
        };
        let gid = skrifa::GlyphId16::new(u16::try_from(glyph).unwrap_or(u16::MAX));
        let Some(range) = colr.v0_base_glyph(gid.into()).ok().flatten() else {
            return Ok(Vec::new());
        };
        if range.len() > 256 {
            return Err(Error::limit("COLR v0 glyph exceeds 256 layers"));
        }
        let fg_a = foreground & 0xff;
        let palette_idx = u16::try_from(palette).unwrap_or(0);
        let color_records = cpal.color_records_array().and_then(std::result::Result::ok);
        let pal_start = cpal
            .color_record_indices()
            .get(usize::from(palette_idx))
            .map_or(0, |v| usize::from(v.get()));
        let mut out = Vec::with_capacity(range.len());
        for layer_idx in range {
            let Ok(layer) = colr.v0_layer(layer_idx) else {
                continue;
            };
            let (lgid, pidx) = layer;
            let color = if pidx == 0xffff {
                foreground
            } else if let Some(records) = color_records {
                if let Some(rec) = records.get(pal_start + usize::from(pidx)) {
                    let a = (u32::from(rec.alpha) * fg_a + 127) / 255;
                    u32::from_be_bytes([rec.red, rec.green, rec.blue, a as u8])
                } else {
                    foreground
                }
            } else {
                foreground
            };
            out.push(FontColorLayer {
                glyph: u32::from(lgid.to_u16()),
                color,
            });
        }
        Ok(out)
    }

    /// Extract unhinted glyph outline in 1000-em y-up units (`exr_font_glyph_outline`).
    pub fn glyph_outline(&self, index: usize, glyph: u32) -> Result<Vec<PathSegment>> {
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        let font_ref = SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.face_index)
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let Some(outline) = font_ref.outline_glyphs().get(GlyphId::new(glyph)) else {
            return Ok(Vec::new());
        };
        let loc = font_ref.axes().location(face.var_settings.iter().copied());
        let mut pen = SegmentPen(Vec::new());
        outline
            .draw(
                DrawSettings::unhinted(Size::new(1_000.0), LocationRef::new(loc.coords())),
                &mut pen,
            )
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        Ok(pen.0)
    }

    /// Extract best-fit sbix/CBDT color bitmap glyph (`exr_font_glyph_image`).
    pub fn glyph_image(&self, index: usize, glyph: u32, pixels: f32) -> Result<Option<GlyphImage>> {
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        let Ok(gid) = u16::try_from(glyph) else {
            return Ok(None);
        };
        if self.has_cbdt_tables(index) {
            return Ok(decode_cbdt_glyph(
                face.input.data.as_slice(),
                face.input.face_index,
                gid,
                pixels,
            ));
        }
        let Some(swash_font) =
            swash::FontRef::from_index(face.input.data.as_slice(), face.input.face_index as usize)
        else {
            return Ok(None);
        };
        let mut ctx = ScaleContext::new();
        let mut scaler = ctx
            .builder(swash_font)
            .size(pixels.max(1.0))
            .normalized_coords(&face.norm_coords)
            .build();
        let Some(img) = scaler.scale_color_bitmap(gid, StrikeWith::BestFit) else {
            return Ok(None);
        };
        if img.placement.width == 0 || img.placement.height == 0 {
            return Ok(None);
        }
        let bm = Bitmap::from_raw(
            img.placement.width,
            img.placement.height,
            img.placement.width * 4,
            4,
            img.data,
        )?;
        Ok(Some(GlyphImage {
            bitmap: bm,
            left: img.placement.left as f32,
            top: -(img.placement.top as f32),
            scale: 1.0,
            flags: 0,
        }))
    }

    /// Returns whether face `index` contains both `CBLC` and `CBDT` tables.
    pub(crate) fn has_cbdt_tables(&self, index: usize) -> bool {
        let Some(face) = self.faces.get(index) else {
            return false;
        };
        SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.face_index).is_ok_and(
            |f| {
                f.table_data(Tag::new(b"CBLC")).is_some()
                    && f.table_data(Tag::new(b"CBDT")).is_some()
            },
        )
    }

    /// Snapshot cumulative font cache statistics (`exr_font_cache_stats_get`).
    pub fn cache_stats(&self) -> FontCacheStats {
        self.caches
            .lock()
            .map_or_else(|_| FontCacheStats::default(), |c| c.stats)
    }

    /// Record a glyph raster cache lookup for stats tracking.
    pub(crate) fn record_glyph_cache(&self, hit: bool, evicted: bool) {
        if let Ok(mut c) = self.caches.lock() {
            c.stats.glyph_requests += 1;
            if hit {
                c.stats.glyph_hits += 1;
            } else {
                c.stats.glyph_misses += 1;
            }
            if evicted {
                c.stats.glyph_evictions += 1;
            }
        }
    }

    /// Build a `cosmic_text::FontSystem` strictly populated with this font set's faces
    /// (zero implicit system font discovery).
    pub fn to_cosmic_font_system(&self) -> cosmic_text::FontSystem {
        let sources: Vec<cosmic_text::fontdb::Source> = self
            .faces
            .iter()
            .map(|f| {
                let bytes = Arc::clone(&f.input.data);
                cosmic_text::fontdb::Source::Binary(bytes)
            })
            .collect();
        let mut fs = cosmic_text::FontSystem::new_with_fonts(sources);
        if let Some(first_fam) = self
            .faces
            .first()
            .map(|f| f.family.as_str())
            .filter(|s| !s.is_empty())
        {
            fs.db_mut().set_serif_family(first_fam);
            fs.db_mut().set_sans_serif_family(first_fam);
            fs.db_mut().set_monospace_family(first_fam);
        }
        fs
    }

    /// Shape a horizontal UTF-8 run on one face in logical order (`exr_shape`).
    pub fn shape(
        &self,
        index: usize,
        utf8: &str,
        options: &ShapeOptions<'_>,
    ) -> Result<Vec<ShapedGlyph>> {
        self.shape_inner(index, utf8, options, false)
    }

    /// Shape a vertical UTF-8 run using `vert`/`vrt2` and vertical metrics (`exr_shape_vertical`).
    ///
    /// `advance_y` is negative for downward progression in y-up font coordinates.
    pub fn shape_vertical(
        &self,
        index: usize,
        utf8: &str,
        options: &ShapeOptions<'_>,
    ) -> Result<Vec<ShapedGlyph>> {
        self.shape_inner(index, utf8, options, true)
    }

    fn shape_inner(
        &self,
        index: usize,
        utf8: &str,
        options: &ShapeOptions<'_>,
        vertical: bool,
    ) -> Result<Vec<ShapedGlyph>> {
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        if !options.font_size.is_finite() || options.font_size <= 0.0 || options.font_size > 4_096.0
        {
            return Err(Error::argument("Invalid shaping font size"));
        }
        if utf8.is_empty() {
            return Ok(Vec::new());
        }
        check_cancelled(options.control)?;

        let cacheable = options.features.is_empty()
            && options.control.is_none()
            && utf8.len() <= MAX_SHAPE_CACHE_RUN_BYTES;
        let cache_key = cacheable.then(|| ShapeCacheKey {
            face_index: index,
            text: utf8.to_owned(),
            font_size_bits: options.font_size.to_bits(),
            direction: match options.direction {
                Direction::Auto => 0,
                Direction::Ltr => 1,
                Direction::Rtl => 2,
            },
            script: options.script,
            language: options.language,
            vertical,
            context_before: options.context_before,
            context_after: options.context_after,
        });
        if let Some(ref key) = cache_key {
            if let Ok(mut caches) = self.caches.lock() {
                caches.stats.shaping_requests += 1;
                if let Some(hit) = caches.shape_cache.get(key).cloned() {
                    caches.stats.shaping_hits += 1;
                    return Ok(hit);
                }
                caches.stats.shaping_misses += 1;
            }
        } else if let Ok(mut caches) = self.caches.lock() {
            caches.stats.shaping_bypasses += 1;
        }

        let hb_font =
            harfrust::FontRef::from_index(face.input.data.as_slice(), face.input.face_index)
                .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let shaper_data = ShaperData::new(&hb_font);
        let vars: Vec<harfrust::Variation> = face
            .var_settings
            .iter()
            .map(|&(tag, value)| harfrust::Variation { tag, value })
            .collect();
        let instance = ShaperInstance::from_variations(&hb_font, vars);
        let shaper = shaper_data
            .shaper(&hb_font)
            .instance(Some(&instance))
            .build();

        let mut buffer = UnicodeBuffer::new();
        buffer.set_cluster_level(harfrust::BufferClusterLevel::MonotoneGraphemes);
        if options.context_before != 0
            && let Some(ch) = char::from_u32(options.context_before)
        {
            let mut s = [0u8; 4];
            buffer.set_pre_context(ch.encode_utf8(&mut s));
        }
        buffer.push_str(utf8);
        if options.context_after != 0
            && let Some(ch) = char::from_u32(options.context_after)
        {
            let mut s = [0u8; 4];
            buffer.set_post_context(ch.encode_utf8(&mut s));
        }
        if vertical {
            buffer.set_direction(harfrust::Direction::TopToBottom);
        } else {
            match options.direction {
                Direction::Rtl => buffer.set_direction(harfrust::Direction::RightToLeft),
                Direction::Ltr => buffer.set_direction(harfrust::Direction::LeftToRight),
                Direction::Auto => {}
            }
        }
        if options.script != 0 {
            let tag = harfrust::Tag::new(&ot_tag_bytes(options.script));
            if let Some(script) = harfrust::Script::from_iso15924_tag(tag) {
                buffer.set_script(script);
            }
        }
        if options.language != 0 {
            let bytes = ot_tag_bytes(options.language);
            let len = bytes.iter().position(|&b| b == b' ' || b == 0).unwrap_or(4);
            if let Ok(s) = std::str::from_utf8(&bytes[..len])
                && let Ok(lang) = s.parse::<harfrust::Language>()
            {
                buffer.set_language(lang);
            }
        }
        buffer.guess_segment_properties();
        if vertical {
            buffer.set_direction(harfrust::Direction::TopToBottom);
        }

        let mut features: Vec<harfrust::Feature> = options
            .features
            .iter()
            .map(|f| {
                harfrust::Feature::new(
                    harfrust::Tag::new(&ot_tag_bytes(f.tag)),
                    f.value,
                    0..usize::MAX,
                )
            })
            .collect();
        if vertical {
            // Prefer `vrt2` over `vert` when the font declares `vrt2` (matching OpenType vrt2
            // superseding vert and src/opentype.c:1994), and enable `vkrn` without horizontal `kern`.
            let has_vrt2 = harfrust_has_gsub_feature(
                face.input.data.as_slice(),
                face.input.face_index,
                *b"vrt2",
            );
            if !options
                .features
                .iter()
                .any(|f| f.tag == ot_tag(b'v', b'r', b't', b'2'))
            {
                features.push(harfrust::Feature::new(
                    harfrust::Tag::new(b"vrt2"),
                    u32::from(has_vrt2),
                    0..usize::MAX,
                ));
            }
            if !options
                .features
                .iter()
                .any(|f| f.tag == ot_tag(b'v', b'e', b'r', b't'))
            {
                features.push(harfrust::Feature::new(
                    harfrust::Tag::new(b"vert"),
                    u32::from(!has_vrt2),
                    0..usize::MAX,
                ));
            }
            if !options
                .features
                .iter()
                .any(|f| f.tag == ot_tag(b'v', b'k', b'r', b'n'))
            {
                features.push(harfrust::Feature::new(
                    harfrust::Tag::new(b"vkrn"),
                    1,
                    0..usize::MAX,
                ));
            }
            if !options
                .features
                .iter()
                .any(|f| f.tag == ot_tag(b'k', b'e', b'r', b'n'))
            {
                features.push(harfrust::Feature::new(
                    harfrust::Tag::new(b"kern"),
                    0,
                    0..usize::MAX,
                ));
            }
        }

        let out_buf = shaper.shape(buffer, &features);
        let infos = out_buf.glyph_infos();
        let positions = out_buf.glyph_positions();
        let scale = options.font_size / face.metrics.units_per_em.max(1.0);
        let is_rtl_out = !vertical && matches!(options.direction, Direction::Rtl);

        let mut glyphs = Vec::with_capacity(infos.len());
        for (info, pos) in infos.iter().zip(positions.iter()) {
            let start = (info.cluster as usize).min(utf8.len());
            let mut flags = GLYPH_SHAPED;
            if vertical {
                flags |= GLYPH_VERTICAL;
            }
            if info.glyph_id == 0 {
                flags |= GLYPH_MISSING;
            }
            let (advance_x, advance_y) = if vertical {
                let ay = if pos.y_advance != 0 {
                    pos.y_advance as f32 * scale
                } else {
                    -options.font_size
                };
                (0.0, if ay > 0.0 { -ay } else { ay })
            } else {
                (pos.x_advance as f32 * scale, pos.y_advance as f32 * scale)
            };
            glyphs.push(ShapedGlyph {
                start,
                end: utf8.len(),
                glyph: info.glyph_id,
                advance_x,
                advance_y,
                offset_x: pos.x_offset as f32 * scale,
                offset_y: pos.y_offset as f32 * scale,
                flags,
            });
        }

        // Convert harfrust visual RTL output back to logical cluster order (matching exr_shape).
        if is_rtl_out {
            glyphs.reverse();
        }
        // Compute tight cluster end byte offsets in logical order.
        for i in (0..glyphs.len()).rev() {
            if i + 1 < glyphs.len() {
                if glyphs[i + 1].start == glyphs[i].start {
                    glyphs[i].end = glyphs[i + 1].end;
                } else {
                    glyphs[i].end = glyphs[i + 1].start.max(glyphs[i].start);
                }
            }
        }

        if let Some(key) = cache_key
            && let Ok(mut caches) = self.caches.lock()
        {
            if caches.shape_cache.len() >= MAX_SHAPE_CACHE_ENTRIES {
                caches.shape_cache.clear();
                caches.stats.shaping_evictions += MAX_SHAPE_CACHE_ENTRIES as u64;
            }
            caches.shape_cache.insert(key, glyphs.clone());
        }
        Ok(glyphs)
    }

    /// Returns whether face `index` advertises color tables (COLR/CBDT/sbix/SVG).
    pub fn is_color_face(&self, index: usize) -> bool {
        self.faces.get(index).is_some_and(|f| f.is_color)
    }
}

fn harfrust_has_gsub_feature(data: &[u8], face_index: u32, tag: [u8; 4]) -> bool {
    let Ok(font_ref) = SkrifaFontRef::from_index(data, face_index) else {
        return false;
    };
    let Ok(gsub) = font_ref.gsub() else {
        return false;
    };
    let Ok(list) = gsub.feature_list() else {
        return false;
    };
    let want = Tag::new(&tag);
    list.feature_records()
        .iter()
        .any(|rec| rec.feature_tag() == want)
}

fn read_be_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_be_bytes(bytes))
}

fn read_be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

/// Pure-Rust CBLC/CBDT PNG strike decoder supporting index subtable formats 1..=5
/// and image formats 17..=19 (avoiding `swash` 0.2.11's index format 4 infinite loop).
fn decode_cbdt_glyph(data: &[u8], face_index: u32, glyph: u16, pixels: f32) -> Option<GlyphImage> {
    let font_ref = SkrifaFontRef::from_index(data, face_index).ok()?;
    let cblc_data = font_ref.table_data(Tag::new(b"CBLC"))?;
    let cbdt_data = font_ref.table_data(Tag::new(b"CBDT"))?;
    let cblc = cblc_data.as_bytes();
    let cbdt = cbdt_data.as_bytes();

    let major = read_be_u16(cblc, 0)?;
    if major != 2 && major != 3 {
        return None;
    }
    let num_sizes = read_be_u32(cblc, 4)? as usize;
    let target_ppem = pixels.max(1.0);

    // Choose best-fit strike covering `glyph`: smallest ppem >= target, else largest ppem.
    let mut best_strike: Option<(usize, u16)> = None;
    let mut best_ge = false;
    for i in 0..num_sizes {
        let base = 8usize.checked_add(i.checked_mul(48)?)?;
        let first = read_be_u16(cblc, base + 40)?;
        let last = read_be_u16(cblc, base + 42)?;
        if glyph < first || glyph > last {
            continue;
        }
        let ppem_x = u16::from(*cblc.get(base + 44)?);
        let ppem_y = u16::from(*cblc.get(base + 45)?);
        let ppem = if ppem_y != 0 { ppem_y } else { ppem_x };
        let is_ge = f32::from(ppem) >= target_ppem;
        let replace = match best_strike {
            None => true,
            Some((_, prev_ppem)) => {
                if is_ge && !best_ge {
                    true
                } else if is_ge && best_ge {
                    ppem < prev_ppem
                } else if !is_ge && !best_ge {
                    ppem > prev_ppem
                } else {
                    false
                }
            }
        };
        if replace {
            best_strike = Some((base, ppem));
            best_ge = is_ge;
        }
    }

    let (strike_base, ppem) = best_strike?;
    let array_off = read_be_u32(cblc, strike_base)? as usize;
    let sub_count = read_be_u32(cblc, strike_base + 8)? as usize;
    let flags = *cblc.get(strike_base + 47)?;

    for i in 0..sub_count {
        let elem = array_off.checked_add(i.checked_mul(8)?)?;
        let first = read_be_u16(cblc, elem)?;
        let last = read_be_u16(cblc, elem + 2)?;
        if glyph < first {
            return None;
        }
        if glyph > last {
            continue;
        }
        let add = read_be_u32(cblc, elem + 4)? as usize;
        let sub_off = array_off.checked_add(add)?;
        let index_fmt = read_be_u16(cblc, sub_off)?;
        let image_fmt = read_be_u16(cblc, sub_off + 2)?;
        let image_base = read_be_u32(cblc, sub_off + 4)? as usize;
        let base = sub_off + 8;

        let (img_off, img_len, index_metrics) = match index_fmt {
            1 => {
                let idx = usize::from(glyph - first);
                let o1 = read_be_u32(cblc, base.checked_add(idx.checked_mul(4)?)?)? as usize;
                let o2 = read_be_u32(cblc, base.checked_add((idx + 1).checked_mul(4)?)?)? as usize;
                if o2 <= o1 {
                    return None;
                }
                (image_base.checked_add(o1)?, o2 - o1, None)
            }
            2 => {
                let img_size = read_be_u32(cblc, base)? as usize;
                let bx = (*cblc.get(base + 6)?).cast_signed();
                let by = (*cblc.get(base + 7)?).cast_signed();
                let idx = usize::from(glyph - first);
                let off = image_base.checked_add(img_size.checked_mul(idx)?)?;
                (off, img_size, Some((bx, by)))
            }
            3 => {
                let idx = usize::from(glyph - first);
                let o1 = usize::from(read_be_u16(cblc, base.checked_add(idx.checked_mul(2)?)?)?);
                let o2 = usize::from(read_be_u16(
                    cblc,
                    base.checked_add((idx + 1).checked_mul(2)?)?,
                )?);
                if o2 <= o1 {
                    return None;
                }
                (image_base.checked_add(o1)?, o2 - o1, None)
            }
            4 => {
                let num_glyphs = read_be_u32(cblc, base)? as usize;
                let arr = base + 4;
                let mut lo = 0usize;
                let mut hi = num_glyphs;
                let mut found = None;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let rec = arr.checked_add(mid.checked_mul(4)?)?;
                    let id = read_be_u16(cblc, rec)?;
                    match glyph.cmp(&id) {
                        std::cmp::Ordering::Less => hi = mid,
                        std::cmp::Ordering::Greater => lo = mid + 1,
                        std::cmp::Ordering::Equal => {
                            let o1 = usize::from(read_be_u16(cblc, rec + 2)?);
                            let o2 = usize::from(read_be_u16(cblc, rec + 6)?);
                            if o2 <= o1 {
                                return None;
                            }
                            found = Some((image_base.checked_add(o1)?, o2 - o1, None));
                            break;
                        }
                    }
                }
                found?
            }
            5 => {
                let img_size = read_be_u32(cblc, base)? as usize;
                let bx = (*cblc.get(base + 6)?).cast_signed();
                let by = (*cblc.get(base + 7)?).cast_signed();
                let num_glyphs = read_be_u32(cblc, base + 12)? as usize;
                let arr = base + 16;
                let mut lo = 0usize;
                let mut hi = num_glyphs;
                let mut found = None;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let id = read_be_u16(cblc, arr.checked_add(mid.checked_mul(2)?)?)?;
                    match glyph.cmp(&id) {
                        std::cmp::Ordering::Less => hi = mid,
                        std::cmp::Ordering::Greater => lo = mid + 1,
                        std::cmp::Ordering::Equal => {
                            let off = image_base.checked_add(img_size.checked_mul(mid)?)?;
                            found = Some((off, img_size, Some((bx, by))));
                            break;
                        }
                    }
                }
                found?
            }
            _ => return None,
        };

        let slice_end = img_off.checked_add(img_len)?;
        let entry = cbdt.get(img_off..slice_end)?;
        let (bx, by, png_bytes) = match image_fmt {
            17 => {
                let (bx, by) = if (flags & 2) != 0 {
                    (0i8, 0i8)
                } else {
                    (
                        (*entry.get(2)?).cast_signed(),
                        (*entry.get(3)?).cast_signed(),
                    )
                };
                let png_len = read_be_u32(entry, 5)? as usize;
                let png = entry.get(9..9usize.checked_add(png_len)?)?;
                (bx, by, png)
            }
            18 => {
                let bx = (*entry.get(2)?).cast_signed();
                let by = (*entry.get(3)?).cast_signed();
                let png_len = read_be_u32(entry, 8)? as usize;
                let png = entry.get(12..12usize.checked_add(png_len)?)?;
                (bx, by, png)
            }
            19 => {
                let (bx, by) = index_metrics?;
                let png_len = read_be_u32(entry, 0)? as usize;
                let png = entry.get(4..4usize.checked_add(png_len)?)?;
                (bx, by, png)
            }
            _ => return None,
        };
        let bitmap = crate::graphics::decode_image(png_bytes).ok()?;
        let scale = if ppem > 0 {
            target_ppem / f32::from(ppem)
        } else {
            1.0
        };
        return Some(GlyphImage {
            bitmap,
            left: f32::from(bx),
            top: -f32::from(by),
            scale,
            flags: 0,
        });
    }
    None
}

struct SegmentPen(Vec<PathSegment>);

impl OutlinePen for SegmentPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0
            .push(PathSegment::move_to(f64::from(x), f64::from(y)));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0
            .push(PathSegment::line_to(f64::from(x), f64::from(y)));
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.push(PathSegment::quad_to(
            f64::from(cx0),
            f64::from(cy0),
            f64::from(x),
            f64::from(y),
        ));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.push(PathSegment::cubic_to(
            f64::from(cx0),
            f64::from(cy0),
            f64::from(cx1),
            f64::from(cy1),
            f64::from(x),
            f64::from(y),
        ));
    }
    fn close(&mut self) {
        self.0.push(PathSegment::close());
    }
}

fn read_face_family(font_ref: &SkrifaFontRef<'_>) -> Option<String> {
    use skrifa::string::StringId;
    for id in [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME] {
        if let Some(s) = font_ref
            .localized_strings(id)
            .english_or_first()
            .map(|s| s.to_string())
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

// ---------- Hyphenation (`exr_hyphenator`) ----------

/// Discretionary break replacement (`exr_hyphen_break`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyphenBreak {
    /// Byte offset inside the original word where the break applies.
    pub point: usize,
    /// Original byte span start replaced if the break is taken.
    pub start: usize,
    /// Original byte span exclusive end replaced if the break is taken.
    pub end: usize,
    /// Literal UTF-8 emitted before the hyphen at the end of the left line.
    pub before: String,
    /// Literal UTF-8 emitted at the start of the next line.
    pub after: String,
}

/// Case-preservation policy for native pattern dictionaries (`exr_hyphen_case_policy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HyphenCasePolicy {
    /// Emit literal replacement strings without case mapping.
    #[default]
    Literal = 0,
    /// Preserve uniform lower/upper or initial title case.
    Word = 1,
}

/// TeX-style pattern dictionary input (`exr_hyphen_pattern_input`).
#[derive(Debug, Clone)]
pub struct HyphenPatternInput {
    /// ASCII BCP47-style language tag (empty = untagged).
    pub language: String,
    /// UTF-8 TeX pattern file contents.
    pub patterns: String,
    /// Minimum graphemes retained before a break (`0` uses file/default 2).
    pub left_min: u32,
    /// Minimum graphemes retained after a break (`0` uses file/default 2).
    pub right_min: u32,
}

/// Callback signature for basic hyphen break providers (`exr_hyphenate_fn`).
pub type HyphenProviderFn =
    Arc<dyn Fn(&str, &str, &mut [u8], Option<&Control<'_>>) -> Result<()> + Send + Sync>;

/// Callback signature for discretionary hyphen break providers (`exr_hyphenate_discretionary_fn`).
pub type HyphenDiscretionaryFn =
    Arc<dyn Fn(&str, &str, Option<&Control<'_>>) -> Result<Vec<HyphenBreak>> + Send + Sync>;

struct PatternDict {
    left_min: usize,
    right_min: usize,
    patterns: HashMap<String, Vec<(usize, u8)>>,
    no_hyphen: Vec<String>,
}

enum HyphenBackend {
    Callback(HyphenProviderFn),
    Discretionary(HyphenDiscretionaryFn),
    Patterns {
        dicts: BTreeMap<String, PatternDict>,
        case_policy: HyphenCasePolicy,
    },
}

/// Immutable language hyphenator (`exr_hyphenator`).
pub struct Hyphenator {
    backend: HyphenBackend,
    memory_bytes: usize,
}

impl std::fmt::Debug for Hyphenator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hyphenator")
            .field("memory_bytes", &self.memory_bytes)
            .finish_non_exhaustive()
    }
}

impl Hyphenator {
    /// Create a hyphenator backed by a custom break-bitmap callback.
    pub fn from_callback(cb: HyphenProviderFn) -> Self {
        Self {
            backend: HyphenBackend::Callback(cb),
            memory_bytes: 0,
        }
    }

    /// Create a hyphenator backed by a discretionary replacement callback.
    pub fn from_discretionary(cb: HyphenDiscretionaryFn) -> Self {
        Self {
            backend: HyphenBackend::Discretionary(cb),
            memory_bytes: 0,
        }
    }

    /// Create a native TeX-style pattern hyphenator (`exr_hyphenator_create_patterns_ex`).
    pub fn from_patterns(
        inputs: &[HyphenPatternInput],
        byte_budget: usize,
        case_policy: HyphenCasePolicy,
    ) -> Result<Self> {
        if inputs.is_empty() || inputs.len() > 64 {
            return Err(Error::argument(
                "Hyphenator requires 1..=64 language dictionaries",
            ));
        }
        let budget = if byte_budget == 0 {
            32 * 1024 * 1024
        } else {
            byte_budget
        };
        if budget > 128 * 1024 * 1024 {
            return Err(Error::limit("Hyphenator budget exceeds 128 MiB"));
        }
        let mut dicts = BTreeMap::new();
        let mut total_in = 0usize;
        let mut mem = 0usize;
        for input in inputs {
            if input.patterns.len() > 8 * 1024 * 1024 {
                return Err(Error::limit("Single hyphen dictionary exceeds 8 MiB"));
            }
            total_in += input.patterns.len();
            if total_in > 32 * 1024 * 1024 {
                return Err(Error::limit("Total hyphen dictionaries exceed 32 MiB"));
            }
            if input.left_min > 64 || input.right_min > 64 {
                return Err(Error::argument("HYPHENMIN exceeds 64"));
            }
            let key = input.language.trim().to_ascii_lowercase();
            let mut left_min = if input.left_min == 0 {
                2
            } else {
                input.left_min as usize
            };
            let mut right_min = if input.right_min == 0 {
                2
            } else {
                input.right_min as usize
            };
            let mut patterns: HashMap<String, Vec<(usize, u8)>> = HashMap::new();
            let mut no_hyphen = Vec::new();
            for raw_line in input.patterns.lines() {
                let line = raw_line.split(['%', '#']).next().unwrap_or("").trim();
                if line.is_empty() {
                    continue;
                }
                if let Some(rest) = line.strip_prefix("LEFTHYPHENMIN") {
                    if input.left_min == 0
                        && let Ok(v) = rest.trim().parse::<usize>()
                    {
                        left_min = v.clamp(1, 64);
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix("RIGHTHYPHENMIN") {
                    if input.right_min == 0
                        && let Ok(v) = rest.trim().parse::<usize>()
                    {
                        right_min = v.clamp(1, 64);
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix("NOHYPHEN") {
                    for w in rest.split([',', ' ', '\t']).filter(|s| !s.is_empty()) {
                        no_hyphen.push(w.to_lowercase());
                    }
                    continue;
                }
                if line.starts_with('\\') {
                    return Err(Error::format(
                        "Raw TeX commands are rejected in pattern files",
                    ));
                }
                for token in line.split_whitespace() {
                    if token == "NEXTLEVEL" || token.starts_with("COMPOUND") {
                        continue;
                    }
                    let mut chars = String::new();
                    let mut weights = Vec::new();
                    let mut pos = 0usize;
                    let mut pending_digit = 0u8;
                    for ch in token.chars() {
                        if let Some(d) = ch.to_digit(10) {
                            pending_digit = d as u8;
                        } else {
                            if pending_digit > 0 {
                                weights.push((pos, pending_digit));
                                pending_digit = 0;
                            }
                            chars.push(ch);
                            pos += 1;
                        }
                    }
                    if pending_digit > 0 {
                        weights.push((pos, pending_digit));
                    }
                    if !chars.is_empty() && !weights.is_empty() {
                        let norm: String = chars.nfc().collect::<String>().to_lowercase();
                        mem += norm.len() + weights.len() * 2 + 16;
                        if mem > budget {
                            return Err(Error::limit("Hyphenator dictionary exceeds byte budget"));
                        }
                        patterns.insert(norm, weights);
                    }
                }
            }
            dicts.insert(
                key,
                PatternDict {
                    left_min,
                    right_min,
                    patterns,
                    no_hyphen,
                },
            );
        }
        Ok(Self {
            backend: HyphenBackend::Patterns { dicts, case_policy },
            memory_bytes: mem,
        })
    }

    /// Create a pattern hyphenator loaded with the bundled English (`en-US`)
    /// TeX patterns (`exr_hyphenator_create_builtin`).
    ///
    /// Zero values for `left_min`/`right_min` default to `3` graphemes per side.
    /// Non-English language tags produce no breaks.
    pub fn builtin(left_min: u32, right_min: u32) -> Result<Self> {
        let input = HyphenPatternInput {
            language: "en".to_owned(),
            patterns: include_str!("../data/hyph-en-us.pat.txt").to_owned(),
            left_min: if left_min == 0 { 3 } else { left_min },
            right_min: if right_min == 0 { 3 } else { right_min },
        };
        Self::from_patterns(&[input], 0, HyphenCasePolicy::Literal)
    }

    /// Resident pattern memory size (`exr_hyphenator_memory_size`).
    pub fn memory_size(&self) -> usize {
        self.memory_bytes
    }

    /// Return the configured case-preservation policy for pattern dictionaries.
    pub fn case_policy(&self) -> HyphenCasePolicy {
        match &self.backend {
            HyphenBackend::Patterns { case_policy, .. } => *case_policy,
            _ => HyphenCasePolicy::Literal,
        }
    }

    /// Compute discretionary hyphen breaks for `word` (`exr_hyphenator_query`).
    pub fn query(
        &self,
        language: &str,
        word: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<HyphenBreak>> {
        if word.len() > 1_024 || word.chars().count() > 256 {
            return Err(Error::limit(
                "Hyphenation word exceeds 1024 bytes / 256 scalars",
            ));
        }
        check_cancelled(control)?;
        if word.is_empty() {
            return Ok(Vec::new());
        }
        match &self.backend {
            HyphenBackend::Callback(cb) => {
                let mut breaks = vec![0u8; word.len() + 1];
                cb(language, word, &mut breaks, control)?;
                let mut out = Vec::new();
                for (i, &b) in breaks.iter().enumerate() {
                    if b != 0 && i > 0 && i < word.len() && word.is_char_boundary(i) {
                        out.push(HyphenBreak {
                            point: i,
                            start: i,
                            end: i,
                            before: String::new(),
                            after: String::new(),
                        });
                    }
                }
                Ok(out)
            }
            HyphenBackend::Discretionary(cb) => {
                let mut items = cb(language, word, control)?;
                items.sort_by_key(|b| b.point);
                Ok(items)
            }
            HyphenBackend::Patterns {
                dicts,
                case_policy: _,
            } => {
                let Some(dict) = find_pattern_dict(dicts, language) else {
                    return Ok(Vec::new());
                };
                let lower: String = word.nfc().collect::<String>().to_lowercase();
                if dict.no_hyphen.iter().any(|w| w == &lower) {
                    return Ok(Vec::new());
                }
                let graphemes: Vec<(usize, &str)> = word.grapheme_indices(true).collect();
                if graphemes.len() < dict.left_min + dict.right_min {
                    return Ok(Vec::new());
                }
                let folded_chars: Vec<char> = format!(".{lower}.").chars().collect();
                let mut levels = vec![0u8; folded_chars.len() + 1];
                for start in 0..folded_chars.len() {
                    let mut sub = String::new();
                    for len in 1..=(folded_chars.len() - start).min(24) {
                        sub.push(folded_chars[start + len - 1]);
                        if let Some(weights) = dict.patterns.get(&sub) {
                            for &(pos, w) in weights {
                                let target = start + pos;
                                if target < levels.len() && w > levels[target] {
                                    levels[target] = w;
                                }
                            }
                        }
                    }
                }
                let mut out = Vec::new();
                for &(byte_pos, _) in graphemes
                    .iter()
                    .take((graphemes.len() - dict.right_min) + 1)
                    .skip(dict.left_min)
                {
                    // Map grapheme index to approximate char index inside ".word.".
                    let char_idx = 1 + word[..byte_pos].nfc().count();
                    if char_idx < levels.len() && (levels[char_idx] & 1) == 1 {
                        out.push(HyphenBreak {
                            point: byte_pos,
                            start: byte_pos,
                            end: byte_pos,
                            before: String::new(),
                            after: String::new(),
                        });
                    }
                }
                Ok(out)
            }
        }
    }

    /// Compute the break-opportunity bitmap (`word.len() + 1` bytes, `exr_hyphenator_breaks`).
    pub fn breaks(
        &self,
        language: &str,
        word: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<u8>> {
        let mut out = vec![0u8; word.len() + 1];
        for item in self.query(language, word, control)? {
            if item.start == item.end
                && item.before.is_empty()
                && item.after.is_empty()
                && item.point > 0
                && item.point < word.len()
            {
                out[item.point] = 1;
            }
        }
        Ok(out)
    }
}

fn find_pattern_dict<'a>(
    dicts: &'a BTreeMap<String, PatternDict>,
    language: &str,
) -> Option<&'a PatternDict> {
    let mut tag = language.trim().to_ascii_lowercase();
    loop {
        if let Some(d) = dicts.get(&tag) {
            return Some(d);
        }
        if let Some((parent, _)) = tag.rsplit_once('-') {
            tag = parent.to_owned();
        } else {
            break;
        }
    }
    dicts.get("")
}
