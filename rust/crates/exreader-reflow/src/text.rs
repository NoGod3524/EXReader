// SPDX-License-Identifier: MIT

//! Text segmentation (UAX #29 / UAX #14), BiDi (UAX #9 + mirroring), OpenType
//! shaping (horizontal & vertical `vert`/`vrt2` via `harfrust` and `skrifa`),
//! font sets with variable axes, color glyphs, outlines, and TeX-pattern
//! hyphenation mirroring `include/exr/text.h`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::source::read_file_limited;
use exreader_core::text::Direction;
use harfrust::UnicodeBuffer;
use skrifa::color::ColorGlyphFormat;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef as SkrifaFontRef, GlyphId, MetadataProvider, Tag};
mod context;
mod gpos_y;
mod kerning;
mod linebreak;
mod rtl;
mod script;
use script::Features;
pub(crate) use script::script_of;
pub(crate) mod pixel_metrics;
mod shaping;
mod strikes;
mod variation;
mod woff;
use icu_properties::props::{BidiClass as IcuBidiClass, BidiMirroringGlyph, BidiPairedBracketType};
use icu_properties::{CodePointMapData, CodePointMapDataBorrowed};
use icu_segmenter::GraphemeClusterSegmenter;
use unicode_bidi::data_source::BidiMatchedOpeningBracket;
use unicode_bidi::{BidiClass, BidiDataSource, BidiInfo, Level};
fn grapheme_indices(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    GraphemeClusterSegmenter::new()
        .segment_str(text)
        .skip(1)
        .map(move |end| {
            let range = (start, &text[start..end]);
            start = end;
            range
        })
}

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

/// Synthetic outline strength measured in 26.6 pixels below the
/// exclusive em edge. The raster and the pen use the same value.
pub(crate) fn embolden_strength(size: f32) -> f32 {
    ((size.round() * 64. - 1.).max(0.) / 24.).floor() / 64.
}

/// Whether a scalar requires bidirectional analysis of its paragraph.
pub(crate) fn directional(ch: char) -> bool {
    use IcuBidiClass as Class;
    let class = CodePointMapData::<IcuBidiClass>::new().get(ch);
    ch >= '\u{80}'
        && [
            Class::RightToLeft,
            Class::ArabicLetter,
            Class::ArabicNumber,
            Class::LeftToRightEmbedding,
            Class::RightToLeftEmbedding,
            Class::LeftToRightOverride,
            Class::RightToLeftOverride,
            Class::PopDirectionalFormat,
            Class::LeftToRightIsolate,
            Class::RightToLeftIsolate,
            Class::FirstStrongIsolate,
            Class::PopDirectionalIsolate,
        ]
        .contains(&class)
}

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
    /// Scalars of paragraphs whose levels layout resolves, up to each markup
    /// break.
    directional: Vec<bool>,
}

struct IcuBidiData {
    classes: CodePointMapDataBorrowed<'static, IcuBidiClass>,
    mirrors: CodePointMapDataBorrowed<'static, BidiMirroringGlyph>,
}

impl IcuBidiData {
    fn new() -> Self {
        Self {
            classes: CodePointMapData::<IcuBidiClass>::new(),
            mirrors: CodePointMapData::<BidiMirroringGlyph>::new(),
        }
    }

    fn class(&self, c: char) -> BidiClass {
        match self.classes.get(c) {
            IcuBidiClass::LeftToRight => BidiClass::L,
            IcuBidiClass::RightToLeft => BidiClass::R,
            IcuBidiClass::EuropeanNumber => BidiClass::EN,
            IcuBidiClass::EuropeanSeparator => BidiClass::ES,
            IcuBidiClass::EuropeanTerminator => BidiClass::ET,
            IcuBidiClass::ArabicNumber => BidiClass::AN,
            IcuBidiClass::CommonSeparator => BidiClass::CS,
            IcuBidiClass::ParagraphSeparator => BidiClass::B,
            IcuBidiClass::SegmentSeparator => BidiClass::S,
            IcuBidiClass::WhiteSpace => BidiClass::WS,
            IcuBidiClass::LeftToRightEmbedding => BidiClass::LRE,
            IcuBidiClass::LeftToRightOverride => BidiClass::LRO,
            IcuBidiClass::ArabicLetter => BidiClass::AL,
            IcuBidiClass::RightToLeftEmbedding => BidiClass::RLE,
            IcuBidiClass::RightToLeftOverride => BidiClass::RLO,
            IcuBidiClass::PopDirectionalFormat => BidiClass::PDF,
            IcuBidiClass::NonspacingMark => BidiClass::NSM,
            IcuBidiClass::BoundaryNeutral => BidiClass::BN,
            IcuBidiClass::FirstStrongIsolate => BidiClass::FSI,
            IcuBidiClass::LeftToRightIsolate => BidiClass::LRI,
            IcuBidiClass::RightToLeftIsolate => BidiClass::RLI,
            IcuBidiClass::PopDirectionalIsolate => BidiClass::PDI,
            // `OtherNeutral`, and any class added by a later Unicode version.
            _ => BidiClass::ON,
        }
    }
}

impl BidiDataSource for IcuBidiData {
    fn bidi_class(&self, c: char) -> BidiClass {
        self.class(c)
    }

    fn bidi_matched_opening_bracket(&self, c: char) -> Option<BidiMatchedOpeningBracket> {
        let info = self.mirrors.get(c);
        let normalize = |ch: char| if ch == '\u{2329}' { '\u{3008}' } else { ch };
        match info.paired_bracket_type {
            BidiPairedBracketType::Open => Some(BidiMatchedOpeningBracket {
                opening: normalize(c),
                is_open: true,
            }),
            BidiPairedBracketType::Close => Some(BidiMatchedOpeningBracket {
                opening: normalize(info.mirroring_glyph?),
                is_open: false,
            }),
            _ => None,
        }
    }
}

impl BidiAnalysis {
    /// Analyze UTF-8 text using Unicode Bidirectional Algorithm (UAX #9).
    pub fn analyze(text: &str, direction: Direction) -> Result<Self> {
        use unicode_bidi::BidiClass::{B, FSI, LRI, PDI, RLI, S, WS};
        let scalar_count = text.chars().count();
        if scalar_count > Limits::MAX_ITEMS {
            return Err(Error::limit("BiDi input exceeds 4M scalars"));
        }
        let default_level = match direction {
            Direction::Auto => None,
            Direction::Ltr => Some(Level::ltr()),
            Direction::Rtl => Some(Level::rtl()),
        };
        let data = IcuBidiData::new();
        let info = BidiInfo::new_with_data_source(&data, text, default_level);
        let mut scalars = Vec::with_capacity(scalar_count);
        let mut base_levels = Vec::with_capacity(scalar_count);
        let mut paragraph = 0usize;
        for (start, ch) in text.char_indices() {
            let cp = ch as u32;
            let level = if is_bidi_x9_control(&data, cp) {
                u32::MAX
            } else {
                u32::from(
                    info.levels
                        .get(start)
                        .map_or(0, unicode_bidi::Level::number),
                )
            };
            while info
                .paragraphs
                .get(paragraph)
                .is_some_and(|p| start >= p.range.end)
            {
                paragraph += 1;
            }
            let para_level = info
                .paragraphs
                .get(paragraph)
                .map_or(0, |p| u32::from(p.level.number()));
            scalars.push(BidiScalar {
                start,
                end: start + ch.len_utf8(),
                codepoint: cp,
                level,
            });
            base_levels.push(para_level);
        }

        // UAX #9 L1 resets whitespace at paragraph and segment boundaries.
        let mut trailing = true;
        for (scalar, &base) in scalars.iter_mut().zip(&base_levels).rev() {
            if scalar.level == u32::MAX {
                continue;
            }
            match data.class(char::from_u32(scalar.codepoint).unwrap_or_default()) {
                B | S => {
                    trailing = true;
                    scalar.level = base;
                }
                WS | LRI | RLI | FSI | PDI if trailing => scalar.level = base,
                _ => trailing = false,
            }
        }
        Ok(Self {
            scalars,
            base_levels,
            directional: text
                .split_inclusive('\n')
                .flat_map(|part| {
                    let resolved = direction == Direction::Rtl || part.chars().any(directional);
                    part.chars().map(move |_| resolved)
                })
                .collect(),
        })
    }

    /// The level of a scalar in a line. Left-to-right paragraphs keep their
    /// removed controls in place.
    pub(crate) fn line_level(&self, scalar: usize) -> u32 {
        let resolved = self.directional.get(scalar) == Some(&true);
        self.scalars
            .get(scalar)
            .filter(|_| resolved)
            .map_or(0, |s| s.level)
    }

    /// Whether the text needs resolved levels in a line.
    pub(crate) fn directional(&self) -> bool {
        self.directional.contains(&true)
    }

    /// Take the levels behind the byte `at` from an analysis of the text from
    /// the byte `from` on. Returns the new base level.
    pub(crate) fn restart(&mut self, at: usize, own: &Self, from: usize) -> u32 {
        let first = self.scalars.partition_point(|s| s.start < at);
        let skip = own.scalars.partition_point(|s| s.start + from < at);
        let levels = own.scalars[skip..].iter().zip(&own.base_levels[skip..]);
        let targets = self.scalars[first..]
            .iter_mut()
            .zip(&mut self.base_levels[first..]);
        for ((scalar, base), (own, own_base)) in targets.zip(levels) {
            (scalar.level, *base) = (own.level, *own_base);
        }
        self.directional[first..].copy_from_slice(&own.directional[skip..]);
        own.base_level(skip)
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
        // Apply L1 at the requested line boundary without modifying the paragraph.
        let data = IcuBidiData::new();
        let mut tail = end;
        for &i in order.iter().rev() {
            let ch = char::from_u32(self.scalars[i].codepoint).unwrap_or_default();
            if !matches!(
                data.class(ch),
                BidiClass::WS | BidiClass::LRI | BidiClass::RLI | BidiClass::FSI | BidiClass::PDI
            ) {
                break;
            }
            tail = i;
        }
        let level = |idx: usize| {
            if idx >= tail {
                self.base_levels[idx]
            } else {
                self.scalars[idx].level
            }
        };
        // UAX #9 rule L2: reverse contiguous sequences from highest level down to lowest odd level.
        let mut max_level = 0u32;
        let mut min_odd = u32::MAX;
        for &idx in &order {
            let lv = level(idx);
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
                if level(order[i]) >= lv {
                    let start = i;
                    while i < order.len() && level(order[i]) >= lv {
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

fn is_bidi_x9_control(data: &IcuBidiData, cp: u32) -> bool {
    use unicode_bidi::BidiClass::{BN, LRE, LRO, PDF, RLE, RLO};
    char::from_u32(cp).is_some_and(|c| matches!(data.class(c), LRE | RLE | LRO | RLO | PDF | BN))
}

/// Whether line reordering removes a scalar.
pub(crate) fn removed_control(codepoint: u32) -> bool {
    is_bidi_x9_control(&IcuBidiData::new(), codepoint)
}

/// Whether the end of a line resets the level of a scalar.
pub(crate) fn trailing_space(codepoint: u32) -> bool {
    use IcuBidiClass as Class;
    [
        Class::WhiteSpace,
        Class::SegmentSeparator,
        Class::ParagraphSeparator,
        Class::LeftToRightIsolate,
        Class::RightToLeftIsolate,
        Class::FirstStrongIsolate,
        Class::PopDirectionalIsolate,
    ]
    .contains(&CodePointMapData::<Class>::new().get32(codepoint))
}

/// Whether a scalar is a strong left-to-right character.
pub(crate) fn left_to_right(codepoint: u32) -> bool {
    CodePointMapData::<IcuBidiClass>::new().get32(codepoint) == IcuBidiClass::LeftToRight
}

/// Return the Unicode `Bidi_Mirroring_Glyph` for `codepoint` (`exr_bidi_mirror`).
pub fn bidi_mirror(codepoint: u32) -> u32 {
    char::from_u32(codepoint)
        .and_then(|ch| {
            CodePointMapData::<BidiMirroringGlyph>::new()
                .get(ch)
                .mirroring_glyph
        })
        .map_or(codepoint, u32::from)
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
    for idx in GraphemeClusterSegmenter::new().segment_str(text) {
        out[idx] |= BOUNDARY_GRAPHEME;
    }
    out[text.len()] |= BOUNDARY_GRAPHEME | BOUNDARY_LINE | BOUNDARY_MANDATORY;

    linebreak::mark(text, &mut out);
    Ok(out)
}

/// Return `true` if `ch` should remain upright under `text-orientation: mixed`.
pub fn is_vertical_upright_default(ch: char) -> bool {
    use icu_properties::{CodePointMapData, props::VerticalOrientation as Orientation};
    matches!(
        CodePointMapData::<Orientation>::new().get(ch),
        Orientation::Upright | Orientation::TransformedUpright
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
    /// Low 16 bits select the collection face. High bits select a one-based named instance.
    pub face_index: u32,
}

impl FontInput {
    /// Normalize each book source before accepting its face. Unsupported
    /// or malformed resources allow the CSS source list to continue.
    pub(crate) fn embedded(data: Vec<u8>, remaining: usize) -> Option<Self> {
        let limit = remaining.min(32 * 1024 * 1024);
        if data.len() > limit {
            return None;
        }
        let sfnt = woff::decode_woff1(&data, limit).ok()?.unwrap_or(data);
        SkrifaFontRef::from_index(&sfnt, 0).ok()?;
        Some(Self::from_vec(sfnt, 0))
    }

    pub(crate) fn collection_index(&self) -> u32 {
        self.face_index & 0xffff
    }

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
#[derive(Clone)]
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

impl Default for ShapeOptions<'_> {
    fn default() -> Self {
        Self {
            font_size: 24.,
            style_flags: 0,
            direction: Direction::Auto,
            script: 0,
            language: 0,
            features: &[],
            context_before: 0,
            context_after: 0,
            control: None,
        }
    }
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

// The renderer needs the original design-unit widths, including zero.
// Public FaceMetrics exposes normalized widths with a readability minimum.
#[derive(Clone, Copy)]
pub(crate) struct DecorationMetrics {
    pub(crate) units_per_em: f32,
    pub(crate) bitmap_only: bool,
    pub(crate) underline: (f32, f32),
    pub(crate) strike: Option<(f32, f32)>,
}

#[derive(Clone)]
struct FontFace {
    input: FontInput,
    shaping_data: Option<Arc<Vec<u8>>>,
    // Cloned faces keep the same normalized bytes and variation settings.
    shaper: Arc<OnceLock<shaping::FaceShaper>>,
    pairs: Arc<OnceLock<kerning::Pairs>>,
    glyph_only: bool,
    valid_shaping_tables: bool,
    has_gpos_y_advance: bool,
    uses_layout_tables: bool,
    space_glyph: u32,
    axes: Vec<FontAxis>,
    norm_coords: Vec<i16>,
    var_settings: Vec<(Tag, f32)>,
    metrics: FaceMetrics,
    /// `GLYPH_BOLD` and `GLYPH_ITALIC` of the drawn design.
    style: u32,
    decorations: DecorationMetrics,
    // Pixel sizes of embedded bitmaps. None if color strikes are used.
    strikes: Option<Arc<[u8]>>,
    family: String,
    is_color: bool,
}

impl FontFace {
    fn shaping_bytes(&self) -> &[u8] {
        self.shaping_data
            .as_deref()
            .map_or(self.input.data.as_slice(), Vec::as_slice)
    }
}

#[derive(Hash, PartialEq, Eq)]
struct ShapeCacheKey {
    face_index: usize,
    text: String,
    font_size_bits: u32,
    style_flags: u32,
    direction: u8,
    script: u32,
    language: u32,
    vertical: bool,
    fitted: bool,
    context_before: u32,
    context_after: u32,
}

#[derive(Default)]
struct FontCaches {
    line_widths: pixel_metrics::Widths,
    glyph_cache: HashMap<crate::render::GlyphCacheKey, Arc<crate::render::Raster>>,
    glyph_bytes: usize,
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
    ordered_base: usize,
    automatic_tail: usize,
    embedded_styles: Vec<crate::css::ScopedFaceStyle>,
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
        let mut result = Self {
            faces: self.faces.clone(),
            ordered_base: self.ordered_base,
            automatic_tail: self.automatic_tail,
            embedded_styles: self.embedded_styles.clone(),
            caches: Mutex::new(FontCaches::default()),
        };
        if extras.is_empty() {
            return Ok(result);
        }
        let additional = Self::create_managed(extras)?;
        let mut bytes = self
            .faces
            .iter()
            .chain(&additional.faces)
            .map(|f| f.input.data.len())
            .sum::<usize>();
        while result.faces.len() + extras.len() > MAX_FONT_FACES || bytes > MAX_MANAGED_FONT_BYTES {
            if result.automatic_tail == 0 || !result.embedded_styles.is_empty() {
                return Err(Error::limit(
                    "Embedded fonts exceed the combined font limits",
                ));
            }
            result.automatic_tail -= 1;
            result.ordered_base -= 1;
            bytes -= result
                .faces
                .pop()
                .ok_or_else(|| Error::limit("No more automatic font faces"))?
                .input
                .data
                .len();
        }
        result
            .embedded_styles
            .extend(additional.faces.iter().map(|face| {
                (
                    (
                        face.family.clone(),
                        face.metrics.weight >= 600,
                        face.metrics.is_italic,
                    ),
                    None,
                )
            }));
        result.faces.extend(additional.faces);
        Ok(result)
    }

    pub(crate) fn set_managed_order(&mut self, automatic_tail: usize) {
        self.ordered_base = self.faces.len();
        self.automatic_tail = automatic_tail.min(self.ordered_base);
    }

    pub(crate) fn set_embedded_styles(&mut self, styles: &[crate::css::ScopedFaceStyle]) {
        if styles.len() <= self.faces.len().saturating_sub(self.ordered_base) {
            self.embedded_styles = styles.to_vec();
        }
    }

    fn create_inner(
        inputs: &[FontInput],
        allow_glyph_only: bool,
        coords: &[FontCoordinate],
        byte_budget: usize,
    ) -> Result<Self> {
        if inputs.len() > MAX_FONT_FACES {
            return Err(Error::limit("Font set exceeds 32 faces"));
        }
        if inputs.is_empty() {
            return Err(Error::argument("Font set requires 1..=32 faces"));
        }
        if coords.len() > MAX_FONT_COORDS {
            return Err(Error::limit("Variable font coordinate limit exceeded"));
        }
        let mut total_bytes = 0usize;
        for input in inputs {
            if input.data.is_empty() || input.face_index > i32::MAX as u32 {
                return Err(Error::argument("Empty font bytes or invalid face selector"));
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
        let mut unpacked_budget = byte_budget;
        for (idx, input) in inputs.iter().enumerate() {
            let normalized_input =
                if let Some(sfnt) = woff::decode_woff1(input.data.as_slice(), unpacked_budget)? {
                    if input.collection_index() != 0 {
                        return Err(Error::new(
                            exreader_core::error::Status::Font,
                            "WOFF 1.0 does not support collection face indices",
                        ));
                    }
                    unpacked_budget = unpacked_budget.saturating_sub(sfnt.len());
                    FontInput {
                        data: Arc::new(sfnt),
                        face_index: input.face_index,
                    }
                } else {
                    unpacked_budget = unpacked_budget.saturating_sub(input.data.len());
                    input.clone()
                };
            let font_ref = SkrifaFontRef::from_index(
                normalized_input.data.as_slice(),
                normalized_input.collection_index(),
            )
            .map_err(|e| {
                Error::new(
                    exreader_core::error::Status::Font,
                    format!("Invalid font face {idx}: {e}"),
                )
            })?;
            let bitmap_only =
                font_ref.glyf().is_err() && font_ref.cff().is_err() && font_ref.cff2().is_err();
            if bitmap_only && (font_ref.cbdt().is_err() || font_ref.cblc().is_err()) {
                return Err(Error::new(
                    exreader_core::error::Status::Font,
                    "Face has no supported outlines or CBDT strikes",
                ));
            }
            let has_unicode_cmap = font_ref
                .charmap()
                .mappings()
                .any(|(cp, gid)| char::from_u32(cp).is_some() && gid.to_u32() != 0);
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
            let named = (input.face_index >> 16) as usize;
            let instance = if named == 0 {
                Vec::new()
            } else {
                font_ref
                    .named_instances()
                    .get(named - 1)
                    .ok_or_else(|| {
                        Error::new(
                            exreader_core::error::Status::Font,
                            "Unknown named font instance",
                        )
                    })?
                    .user_coords()
                    .collect::<Vec<_>>()
            };
            for (axis_index, axis) in raw_axes.iter().enumerate() {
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
                    instance.get(axis_index).copied().map_or(init, f64::from)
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
            let style = match os2.as_ref().filter(|_| !bitmap_only) {
                Some(table) => {
                    let flags = table.fs_selection().bits();
                    (u32::from(flags & 0x20 != 0) * GLYPH_BOLD)
                        | (u32::from(flags & 0x201 != 0) * GLYPH_ITALIC)
                }
                None => font_ref.head().map_or(0, |t| {
                    u32::from(t.mac_style().bits()) & (GLYPH_BOLD | GLYPH_ITALIC)
                }),
            };
            let decorations = DecorationMetrics {
                units_per_em: upem,
                bitmap_only,
                underline: sk_metrics.underline.as_ref().map_or((0., 0.), |d| {
                    // FreeType centers the scalable face's underline on the
                    // post table position. Bitmap-only faces use post as-is.
                    let width = d.thickness.round();
                    let shift = if bitmap_only {
                        0.
                    } else {
                        (width * 0.5).trunc()
                    };
                    (d.offset.round() - shift, width)
                }),
                strike: sk_metrics
                    .strikeout
                    .as_ref()
                    .map(|d| (d.offset.round(), d.thickness.round())),
            };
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
            let valid_shaping_tables = validate_layout_tables(&font_ref)
                && variation::validate(&font_ref, axes.len()).is_some();
            let has_gpos_y_advance = gpos_y::table_has_y_advance(&font_ref);
            let uses_layout_tables = font_ref.table_data(Tag::new(b"GSUB")).is_some()
                || font_ref.table_data(Tag::new(b"GPOS")).is_some()
                || font_ref.table_data(Tag::new(b"cmap")).is_some_and(|table| {
                    let bytes = table.as_bytes();
                    (0..usize::from(read_be_u16(bytes, 2).unwrap_or_default())).any(|i| {
                        read_be_u32(bytes, 8 + i * 8)
                            .is_some_and(|offset| read_be_u16(bytes, offset as usize) == Some(14))
                    })
                });
            let space_glyph = font_ref
                .charmap()
                .map(' ')
                .map_or(0, skrifa::GlyphId::to_u32);
            let shaping_data = if valid_shaping_tables {
                let source = normalized_input.data.as_slice();
                let face_index = normalized_input.collection_index();
                let varied =
                    variation::normalize_feature_variations(source, face_index, &norm_coords);
                context::normalize_queried_contexts(varied.as_deref().unwrap_or(source), face_index)
                    .or(varied)
                    .map(Arc::new)
            } else {
                None
            };
            let strikes = (!bitmap_only)
                .then(|| pixel_metrics::strike_sizes(&font_ref))
                .flatten();
            faces.push(FontFace {
                input: normalized_input,
                shaping_data,
                shaper: Arc::default(),
                pairs: Arc::default(),
                glyph_only: !has_unicode_cmap,
                valid_shaping_tables,
                has_gpos_y_advance,
                uses_layout_tables,
                space_glyph,
                axes,
                norm_coords,
                var_settings,
                metrics,
                style,
                decorations,
                strikes,
                family,
                is_color,
            });
        }
        Ok(Self {
            faces,
            ordered_base: 0,
            automatic_tail: 0,
            embedded_styles: Vec::new(),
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

    pub(crate) fn decoration_metrics(&self, index: usize) -> Option<&DecorationMetrics> {
        self.faces.get(index).map(|face| &face.decorations)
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
        self.nominal_glyph(index, codepoint) != 0
    }

    /// The glyph mapped to a scalar, or zero.
    pub(crate) fn nominal_glyph(&self, index: usize, codepoint: u32) -> u32 {
        let face = self.faces.get(index).filter(|face| !face.glyph_only);
        face.zip(char::from_u32(codepoint))
            .and_then(|(face, ch)| {
                let data = face.input.data.as_slice();
                let font = SkrifaFontRef::from_index(data, face.input.collection_index());
                font.ok()?.charmap().map(ch)
            })
            .map_or(0, skrifa::GlyphId::to_u32)
    }

    /// Resolve a Unicode scalar to `(font_index, glyph_id)` across the fallback list.
    pub fn map_fallback(&self, codepoint: u32) -> Option<(usize, u32)> {
        let ch = char::from_u32(codepoint)?;
        for (i, face) in self.faces.iter().enumerate() {
            if face.glyph_only {
                continue;
            }
            if let Ok(f) =
                SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.collection_index())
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
        self.pick_face_for_cluster(
            ch.encode_utf8(&mut [0; 4]),
            preferred_families,
            want_bold,
            want_italic,
        )
    }

    /// Prefer a single face covering the grapheme, including its variation
    /// sequence. A caller can fall back to individual scalars on a miss.
    pub fn pick_face_for_cluster(
        &self,
        cluster: &str,
        preferred_families: &[&str],
        want_bold: bool,
        want_italic: bool,
    ) -> Option<usize> {
        self.pick_scoped_face(cluster, preferred_families, want_bold, want_italic, None)
    }

    pub(crate) fn has_embedded_styles(&self) -> bool {
        !self.embedded_styles.is_empty()
    }

    /// Ink extent along a vertical column, relative to the glyph's pen.
    pub(crate) fn vertical_ink(&self, g: &Glyph) -> Option<[f32; 2]> {
        if let Some(metrics) = self.column_glyph(g.font_index, g.glyph, g.size) {
            return Some(metrics.ink);
        }
        let face = self.faces.get(g.font_index)?;
        let font =
            SkrifaFontRef::from_index(&face.input.data, face.input.collection_index()).ok()?;
        let loc = font.axes().location(face.var_settings.iter().copied());
        let bounds = font
            .glyph_metrics(Size::new(g.size), LocationRef::new(loc.coords()))
            .bounds(GlyphId::new(g.glyph))?;
        Some([-g.offset_y - bounds.y_max, -g.offset_y - bounds.y_min])
    }

    pub(crate) fn uses_layout_tables(&self, index: usize) -> bool {
        self.faces
            .get(index)
            .is_some_and(|face| face.uses_layout_tables)
    }

    pub(crate) fn unshaped_missing_advance(&self, index: usize, size: f32) -> Option<f32> {
        let face = self.faces.get(index)?;
        let font =
            SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.collection_index())
                .ok()?;
        if font.table_data(Tag::new(b"GSUB")).is_some()
            || font.table_data(Tag::new(b"GPOS")).is_some()
        {
            return None;
        }
        let hmtx = font.table_data(Tag::new(b"hmtx"))?;
        Some(f32::from(read_be_u16(hmtx.as_bytes(), 0)?) * size / face.metrics.units_per_em.max(1.))
    }

    /// The requested style which the design of a face does not have.
    pub(crate) fn synthetic_style(&self, index: usize, flags: u32) -> u32 {
        flags & !self.face_style(index)
    }

    /// Style of a face. Embedded ones have that of their CSS rule.
    fn face_style(&self, index: usize) -> u32 {
        let first = self.faces.len() - self.embedded_styles.len();
        if index >= first {
            let ((_, bold, italic), _) = &self.embedded_styles[index - first];
            (u32::from(*bold) * GLYPH_BOLD) | (u32::from(*italic) * GLYPH_ITALIC)
        } else {
            self.faces[index].style
        }
    }

    pub(crate) fn pick_scoped_face(
        &self,
        cluster: &str,
        preferred_families: &[&str],
        want_bold: bool,
        want_italic: bool,
        chapter: Option<usize>,
    ) -> Option<usize> {
        if cluster.chars().all(hidden) {
            return None;
        }
        let want = (u32::from(want_bold) * GLYPH_BOLD) | (u32::from(want_italic) * GLYPH_ITALIC);
        let mut best = None;
        let embedded = self.faces.len() - self.embedded_styles.len();
        for (i, face) in self.faces.iter().enumerate() {
            if face.glyph_only {
                continue;
            }
            let Ok(f) = SkrifaFontRef::from_index(
                face.input.data.as_slice(),
                face.input.collection_index(),
            ) else {
                continue;
            };
            let cmap = f.charmap();
            let mut chars = cluster.chars().peekable();
            let mut supported = true;
            let mut unspecified = false;
            while let Some(ch) = chars.next() {
                if hidden(ch) {
                    continue;
                }
                if let Some(&selector) = chars.peek().filter(|&&next| is_selector(next)) {
                    if cmap.map_variant(ch, selector).is_some() {
                        continue;
                    }
                    unspecified = true;
                }
                if cmap.map(ch).is_none_or(|g| g.to_u32() == 0) {
                    supported = false;
                    break;
                }
            }
            if !supported {
                continue;
            }
            let requested = |name: &str| {
                preferred_families
                    .iter()
                    .position(|p| p.eq_ignore_ascii_case(name))
            };
            // Family names come first, then their styles. Later rules of a
            // book replace earlier ones and the fonts of the host. All other
            // fonts of the host keep their order.
            let style = (self.face_style(i) ^ want) & (GLYPH_BOLD | GLYPH_ITALIC);
            let score = if i >= embedded {
                let ((alias, ..), scope) = &self.embedded_styles[i - embedded];
                if chapter.is_some() && scope.is_some() && chapter != *scope {
                    continue;
                }
                let Some(rank) = requested(alias) else {
                    continue;
                };
                (rank, style, 0, self.faces.len() - i)
            } else if i >= self.ordered_base
                && let Some(rank) = requested(&face.family)
            {
                (rank, style, 1, i)
            } else {
                // The manager has already selected and ranked its fonts.
                (usize::MAX, 0, 1, i)
            };
            let score = (unspecified, score);
            if best.is_none_or(|(bs, _)| score < bs) {
                best = Some((score, i));
            }
        }
        best.map(|(_, i)| i)
    }

    /// Return CPAL `(palette_count, entries_per_palette)` (`exr_font_color_palettes`).
    pub fn color_palettes(&self, index: usize) -> Result<(usize, usize)> {
        let face = self.source(index)?;
        let font_ref = SkrifaFontRef::from_index(face.data.as_slice(), face.collection_index())
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let Ok(cpal) = font_ref.cpal() else {
            return Ok((0, 0));
        };
        Ok((
            usize::from(cpal.num_palettes()),
            usize::from(cpal.num_palette_entries()),
        ))
    }

    fn validate_glyph(&self, index: usize, glyph: u32) -> Result<()> {
        let face = self.source(index)?;
        let count = SkrifaFontRef::from_index(&face.data, face.collection_index())
            .ok()
            .and_then(|f| f.maxp().ok())
            .map_or(0, |m| m.num_glyphs());
        if glyph >= u32::from(count) {
            return Err(Error::argument("Glyph index out of range"));
        }
        Ok(())
    }

    /// Query intrinsic color source metadata for one glyph (`exr_font_color_info_get`).
    pub fn color_info(&self, index: usize, glyph: u32) -> Result<FontColorInfo> {
        self.color_info_with_control(index, glyph, None)
    }

    /// Query intrinsic color metadata with cooperative cancellation.
    pub fn color_info_with_control(
        &self,
        index: usize,
        glyph: u32,
        control: Option<&Control<'_>>,
    ) -> Result<FontColorInfo> {
        check_cancelled(control)?;
        self.validate_glyph(index, glyph)?;
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        let font_ref =
            SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.collection_index())
                .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let gid = GlyphId::new(glyph);
        if let Ok(colr) = font_ref.colr()
            && colr.version() >= 1
        {
            match colr.v1_base_glyph(gid) {
                Err(_) => {
                    return Err(Error::new(
                        exreader_core::error::Status::Font,
                        "Malformed COLR v1 paint graph",
                    ));
                }
                Ok(Some(_)) => {
                    if let Some(cg) = font_ref
                        .color_glyphs()
                        .get_with_format(gid, ColorGlyphFormat::ColrV1)
                    {
                        let coords = font_ref.axes().location(face.var_settings.iter().copied());
                        let clip_box = cg
                            .bounding_box(&coords, Size::new(1_000.0))
                            .map(|b| [b.x_min, b.y_min, b.x_max, b.y_max]);
                        let variable = colr.item_variation_store().is_some();
                        return Ok(FontColorInfo {
                            kind: FontColorKind::ColrV1,
                            variable,
                            clip_box,
                        });
                    }
                }
                Ok(None) => {}
            }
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
        if self.svg_data(index, glyph, control)?.is_some() {
            return Ok(FontColorInfo {
                kind: FontColorKind::Svg,
                variable: false,
                clip_box: None,
            });
        }
        Ok(FontColorInfo::default())
    }

    pub(crate) fn svg_data(
        &self,
        index: usize,
        glyph: u32,
        control: Option<&Control<'_>>,
    ) -> Result<Option<&[u8]>> {
        let face = self.source(index)?;
        let font = SkrifaFontRef::from_index(&face.data, face.collection_index())
            .map_err(|_| Error::new(exreader_core::error::Status::Font, "Invalid font"))?;
        let Some(raw) = font.table_data(Tag::new(b"SVG ")) else {
            return Ok(None);
        };
        let bad = || {
            Error::new(
                exreader_core::error::Status::Font,
                "Invalid SVG table directory",
            )
        };
        if read_be_u16(raw.as_bytes(), 0) != Some(0) || read_be_u32(raw.as_bytes(), 6) != Some(0) {
            return Err(bad());
        }
        let data = raw.as_bytes();
        let table = read_be_u32(data, 2).ok_or_else(bad)? as usize;
        let n = usize::from(read_be_u16(data, table).ok_or_else(bad)?);
        let mut previous = None;
        let mut found = None;
        for i in 0..n {
            if i % 64 == 0 {
                check_cancelled(control)?;
            }
            let at = table + 2 + i * 12;
            let lo = read_be_u16(data, at).ok_or_else(bad)?;
            let hi = read_be_u16(data, at + 2).ok_or_else(bad)?;
            if hi < lo || previous.is_some_and(|prev| prev >= lo) {
                return Err(bad());
            }
            previous = Some(hi);
            let start = read_be_u32(data, at + 4).ok_or_else(bad)? as usize;
            let len = read_be_u32(data, at + 8).ok_or_else(bad)? as usize;
            if start < 2 + n * 12 || len == 0 {
                return Err(bad());
            }
            let begin = table.checked_add(start).ok_or_else(bad)?;
            let doc = data
                .get(begin..begin.checked_add(len).ok_or_else(bad)?)
                .ok_or_else(bad)?;
            if (u32::from(lo)..=u32::from(hi)).contains(&glyph) {
                found = Some(doc);
            }
        }
        Ok(found)
    }

    /// Extract COLR v0 layers in back-to-front order (`exr_font_color_layers`).
    pub fn color_layers(
        &self,
        index: usize,
        glyph: u32,
        palette: usize,
        foreground: u32,
    ) -> Result<Vec<FontColorLayer>> {
        self.color_layers_with_control(index, glyph, palette, foreground, None)
    }

    /// Read COLR v0 layers with cancellation between layer records.
    pub fn color_layers_with_control(
        &self,
        index: usize,
        glyph: u32,
        palette: usize,
        foreground: u32,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<FontColorLayer>> {
        check_cancelled(control)?;
        self.validate_glyph(index, glyph)?;
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        let font_ref =
            SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.collection_index())
                .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        if palette
            >= font_ref
                .cpal()
                .map_or(1, |p| usize::from(p.num_palettes()).max(1))
        {
            return Err(Error::argument("Palette out of range"));
        }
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
            check_cancelled(control)?;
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
        self.glyph_outline_with_control(index, glyph, None)
    }

    /// Read unhinted outlines with cooperative cancellation.
    pub fn glyph_outline_with_control(
        &self,
        index: usize,
        glyph: u32,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PathSegment>> {
        self.outline_at_size(index, glyph, Size::new(1_000.0), control)
    }

    /// Return a 1000-em outline decomposed in integral design units for slide paths.
    pub fn glyph_design_outline(&self, index: usize, glyph: u32) -> Result<Vec<PathSegment>> {
        let mut path = self.outline_at_size(index, glyph, Size::unscaled(), None)?;
        let scale = 1000.0 / f64::from(self.metrics(index)?.units_per_em);
        // The unscaled TrueType pen retains half units at implied on-curve
        // points. FreeType divides the signed sum of the two controls by two
        // in integer design coordinates before converting to the 1000-em grid.
        for segment in &mut path {
            for point in &mut segment.points {
                point.x = point.x.trunc() * scale;
                point.y = point.y.trunc() * scale;
            }
        }
        Ok(path)
    }

    fn outline_at_size(
        &self,
        index: usize,
        glyph: u32,
        size: Size,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PathSegment>> {
        check_cancelled(control)?;
        self.validate_glyph(index, glyph)?;
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        let font_ref =
            SkrifaFontRef::from_index(face.input.data.as_slice(), face.input.collection_index())
                .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let Some(outline) = font_ref.outline_glyphs().get(GlyphId::new(glyph)) else {
            return Ok(Vec::new());
        };
        let loc = font_ref.axes().location(face.var_settings.iter().copied());
        let mut pen = SegmentPen {
            start: None,
            segments: Vec::new(),
            control,
            error: None,
        };
        outline
            .draw(
                DrawSettings::unhinted(size, LocationRef::new(loc.coords())),
                &mut pen,
            )
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        if let Some(error) = pen.error {
            return Err(error);
        }
        check_cancelled(control)?;
        Ok(pen.segments)
    }

    /// Extract best-fit sbix/CBDT color bitmap glyph (`exr_font_glyph_image`).
    pub fn glyph_image(&self, index: usize, glyph: u32, pixels: f32) -> Result<Option<GlyphImage>> {
        self.glyph_image_with_control(index, glyph, pixels, None)
    }
    /// Read a bitmap glyph with cancellation while traversing strike records.
    pub fn glyph_image_with_control(
        &self,
        index: usize,
        glyph: u32,
        pixels: f32,
        control: Option<&Control<'_>>,
    ) -> Result<Option<GlyphImage>> {
        self.validate_glyph(index, glyph)?;
        if !(pixels > 0. && pixels <= 4096.) {
            return Err(Error::argument("Invalid bitmap glyph size"));
        }
        check_cancelled(control)?;
        let face = self.source(index)?;
        let font = SkrifaFontRef::from_index(&face.data, face.collection_index())
            .map_err(|_| Error::new(exreader_core::error::Status::Font, "Invalid font"))?;
        let image = if let Some(data) = font.table_data(Tag::new(b"sbix")) {
            strikes::sbix(&font, data.as_bytes(), glyph as usize, pixels, control)?
        } else if let (Some(loc), Some(data)) = (
            font.table_data(Tag::new(b"CBLC")),
            font.table_data(Tag::new(b"CBDT")),
        ) {
            strikes::cbdt(
                loc.as_bytes(),
                data.as_bytes(),
                glyph as usize,
                pixels,
                control,
            )?
        } else {
            None
        };
        check_cancelled(control)?;
        if image
            .as_ref()
            .is_some_and(|i| i.bitmap.width.max(i.bitmap.height) as f32 * i.scale > 8192.0)
        {
            return Err(Error::limit("Scaled bitmap glyph exceeds 8192 pixels"));
        }
        Ok(image)
    }

    /// Snapshot cumulative font cache statistics (`exr_font_cache_stats_get`).
    pub fn cache_stats(&self) -> FontCacheStats {
        self.caches
            .lock()
            .map_or_else(|_| FontCacheStats::default(), |c| c.stats)
    }

    pub(crate) fn raster(
        &self,
        key: crate::render::GlyphCacheKey,
        make: impl FnOnce() -> Result<crate::render::Raster>,
    ) -> Result<Arc<crate::render::Raster>> {
        const CAP: usize = 16 * 1024 * 1024;
        if let Ok(mut cache) = self.caches.lock() {
            cache.stats.glyph_requests += 1;
            if let Some(hit) = cache.glyph_cache.get(&key).cloned() {
                cache.stats.glyph_hits += 1;
                return Ok(hit);
            }
            cache.stats.glyph_misses += 1;
        }
        // Do not hold a cache lock during cancellation or font callbacks.
        let result = Arc::new(make()?);
        let bytes = result.bytes();
        if bytes <= CAP
            && let Ok(mut cache) = self.caches.lock()
        {
            if cache.glyph_cache.len() >= 4096 || cache.glyph_bytes + bytes > CAP {
                cache.stats.glyph_evictions += cache.glyph_cache.len() as u64;
                cache.glyph_cache.clear();
                cache.glyph_bytes = 0;
            }
            if cache.glyph_cache.insert(key, Arc::clone(&result)).is_none() {
                cache.glyph_bytes += bytes;
            }
        }
        Ok(result)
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
        if !(4.0..=256.0).contains(&options.font_size) {
            return Err(Error::argument("Invalid shaping font size"));
        }
        self.shape_with_metrics(index, utf8, options, false, true)
    }

    /// Fit outline widths for targets using 26.6 fixed-point metrics before
    /// pixel snapping. Pass one shaped run in design advances from the specified
    /// face. Fractional positioning adjustments remain unquantized, and bitmap
    /// strikes and variable font metrics retain their own scaling.
    pub fn fit_horizontal_advances_26_6(
        &self,
        index: usize,
        font_size: f32,
        glyphs: &mut [ShapedGlyph],
    ) -> Result<()> {
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        if !font_size.is_finite() || font_size <= 0. || font_size > 4096. {
            return Err(Error::argument("Invalid shaping font size"));
        }
        if !self.is_color_face(index)
            && face.norm_coords.is_empty()
            && let Ok(font) =
                SkrifaFontRef::from_index(&face.input.data, face.input.collection_index())
            && let Some(hhea) = font.table_data(Tag::new(b"hhea"))
            && let Some(hmtx) = font.table_data(Tag::new(b"hmtx"))
            && let Some(last) = read_be_u16(hhea.as_bytes(), 34).and_then(|n| n.checked_sub(1))
        {
            let scale = font_size / face.metrics.units_per_em.max(1.);
            for g in glyphs
                .iter_mut()
                .filter(|g| g.flags & GLYPH_HIDDEN == 0 && g.advance_x > 0.)
            {
                let record = g.glyph.min(u32::from(last)) as usize;
                if let Some(units) = read_be_u16(hmtx.as_bytes(), record * 4) {
                    let nominal = f32::from(units) * scale;
                    g.advance_x = ((nominal * 64.).round() / 64.).round() + (g.advance_x - nominal);
                }
            }
        }
        Ok(())
    }

    /// Glyphs of a font without layout tables. Every scalar keeps its own
    /// range, nominal glyph and measured advance.
    pub(crate) fn unshaped_run(
        &self,
        index: usize,
        text: &str,
        options: &ShapeOptions<'_>,
        vertical: bool,
    ) -> Result<Vec<ShapedGlyph>> {
        check_cancelled(options.control)?;
        let face = (self.faces.get(index))
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        let font = SkrifaFontRef::from_index(&face.input.data, face.input.collection_index())
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let cmap = font.charmap();
        let location = font.axes().location(face.var_settings.iter().copied());
        // Fixed-point scaling could lose a design unit.
        let scale = options.font_size / face.metrics.units_per_em.max(1.);
        let metrics = font.glyph_metrics(Size::unscaled(), LocationRef::new(location.coords()));
        let bold = options.style_flags & GLYPH_BOLD != 0;
        let glyphs = text.char_indices().map(|(start, ch)| {
            let mut glyph = ShapedGlyph {
                start,
                end: start + ch.len_utf8(),
                glyph: 0,
                advance_x: 0.,
                advance_y: 0.,
                offset_x: 0.,
                offset_y: 0.,
                flags: if vertical { GLYPH_VERTICAL } else { 0 },
            };
            if hidden(ch) {
                glyph.flags |= GLYPH_HIDDEN;
                return glyph;
            }
            // The caller has mirrored the text of a column.
            let shown = match options.direction {
                Direction::Rtl if !vertical => bidi_mirror(u32::from(ch)),
                _ => u32::from(ch),
            };
            let id = cmap.map(shown).unwrap_or_default();
            glyph.glyph = id.to_u32();
            if glyph.glyph == 0 {
                glyph.flags |= GLYPH_MISSING;
            }
            if vertical {
                let height = self.painted_height(index, glyph.glyph, options.font_size, bold);
                glyph.advance_y = -height.unwrap_or(options.font_size);
            } else {
                let units = metrics.advance_width(id);
                glyph.advance_x = units.map_or(options.font_size, |units| units * scale);
            }
            glyph
        });
        Ok(glyphs.collect())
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
        if !(4.0..=256.0).contains(&options.font_size) {
            return Err(Error::argument("Invalid shaping font size"));
        }
        self.shape_for_layout(index, utf8, options, true)
    }

    /// Shape source scalars for the public C SDK. Layout retains its own
    /// normalization and marks shaped runs separately for downstream paint.
    #[doc(hidden)]
    pub fn shape_sdk(
        &self,
        index: usize,
        utf8: &str,
        options: &ShapeOptions<'_>,
        vertical: bool,
    ) -> Result<Vec<ShapedGlyph>> {
        if !(4.0..=256.0).contains(&options.font_size) {
            return Err(Error::argument("Invalid shaping font size"));
        }
        let mut glyphs = self.shape_with_metrics(index, utf8, options, vertical, true)?;
        if !vertical {
            let kern = self.run_kerning(index, utf8, options, &glyphs);
            for (glyph, shift) in glyphs.iter_mut().zip(kern.into_iter().skip(1)) {
                glyph.advance_x += shift;
            }
        }
        for glyph in &mut glyphs {
            glyph.flags = (glyph.flags & !GLYPH_SHAPED) | options.style_flags;
        }
        Ok(glyphs)
    }

    /// Shape a run after the layout engine has applied its viewport scale.
    /// The public unscaled shaping entry points have a narrower size range.
    pub fn shape_for_layout(
        &self,
        index: usize,
        utf8: &str,
        options: &ShapeOptions<'_>,
        vertical: bool,
    ) -> Result<Vec<ShapedGlyph>> {
        self.shape_with_metrics(index, utf8, options, vertical, false)
    }

    /// Cursive exit anchors replace the advance of a glyph. Fit the nominal
    /// widths first so those explicit positions keep their fractional part.
    pub(crate) fn shape_with_metrics(
        &self,
        index: usize,
        utf8: &str,
        options: &ShapeOptions<'_>,
        vertical: bool,
        fitted: bool,
    ) -> Result<Vec<ShapedGlyph>> {
        let fitted = fitted && !vertical;
        let face = self
            .faces
            .get(index)
            .ok_or_else(|| Error::argument("Font face index out of range"))?;
        if !options.font_size.is_finite() || options.font_size <= 0.0 || options.font_size > 4_096.0
        {
            return Err(Error::argument("Invalid shaping font size"));
        }
        if options.style_flags & !(GLYPH_BOLD | GLYPH_ITALIC) != 0
            || char::from_u32(options.context_before).is_none()
            || char::from_u32(options.context_after).is_none()
        {
            return Err(Error::argument("Invalid shaping style or context"));
        }
        if options.features.len() > 256 || utf8.len() > 64 * 1024 * 1024 {
            return Err(Error::limit("Shaping input exceeds its limit"));
        }
        if options.features.iter().any(|f| f.tag == 0) {
            return Err(Error::argument("Invalid OpenType feature tag"));
        }
        poll_control(options.control, Stage::Shape, 0, utf8.len() as u64)?;
        if utf8.is_empty() {
            return Ok(Vec::new());
        }

        let cacheable = options.features.is_empty()
            && options.control.is_none_or(|ctrl| ctrl.progress.is_none())
            && utf8.len() <= MAX_SHAPE_CACHE_RUN_BYTES;
        let cache_key = cacheable.then(|| ShapeCacheKey {
            face_index: index,
            text: utf8.to_owned(),
            font_size_bits: options.font_size.to_bits(),
            style_flags: options.style_flags,
            direction: match options.direction {
                Direction::Auto => 0,
                Direction::Ltr => 1,
                Direction::Rtl => 2,
            },
            script: options.script,
            language: options.language,
            vertical,
            fitted,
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

        if !face.valid_shaping_tables {
            return Err(Error::new(
                exreader_core::error::Status::Font,
                "Damaged OpenType shaping table",
            ));
        }
        let shaping_bytes = face.shaping_bytes();
        let hb_font = harfrust::FontRef::from_index(shaping_bytes, face.input.collection_index())
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let sk_font = SkrifaFontRef::from_index(shaping_bytes, face.input.collection_index())
            .map_err(|e| Error::new(exreader_core::error::Status::Font, e.to_string()))?;
        let prepared = face
            .shaper
            .get_or_init(|| shaping::FaceShaper::new(&hb_font, &face.var_settings));
        let shaper = prepared.shaper(&hb_font);
        let run_script = script::requested(options.script, utf8);
        let hebrew = run_script == u32::from_be_bytes(*b"hebr");
        let rtl_script = !vertical
            && options.direction != Direction::Ltr
            && (hebrew || run_script == u32::from_be_bytes(*b"arab"));
        let gpos = (!vertical
            && (face.has_gpos_y_advance || rtl_script || options.direction == Direction::Rtl))
            .then(|| gpos_y::ActiveGpos::new(&sk_font, run_script, options, &face.norm_coords))
            .flatten();

        // The SDK processes supplied combining marks as distinct scalars.
        // Preserve them through the shaper's normalization without changing
        // the source byte offsets.
        let cmap = sk_font.charmap();
        let mut previous = None;
        let source_marks =
            !utf8.is_ascii() && (utf8.chars()).any(|ch| composes(&cmap, previous.replace(ch), ch));
        let make_buffer = || {
            let mut buffer = UnicodeBuffer::new();
            buffer.set_cluster_level(harfrust::BufferClusterLevel::MonotoneGraphemes);
            if options.context_before != 0
                && let Some(ch) = char::from_u32(options.context_before)
            {
                let mut s = [0u8; 4];
                buffer.set_pre_context(ch.encode_utf8(&mut s));
            }
            if source_marks || options.control.is_some() {
                let mut starter = None;
                for (ordinal, (at, ch)) in utf8.char_indices().enumerate() {
                    if ordinal.is_multiple_of(64) {
                        check_cancelled(options.control)?;
                    }
                    if source_marks && composes(&cmap, starter, ch) {
                        buffer.set_cluster_level(harfrust::BufferClusterLevel::Characters);
                        // CGJ blocks canonical recomposition but is transparent
                        // to mark-to-base positioning. Only our synthetic CGJs
                        // have an offset outside the bounded input range.
                        buffer.add('\u{034f}', u32::MAX);
                    }
                    if !combining(ch) {
                        starter = Some(ch);
                    }
                    buffer.add(ch, at as u32);
                }
            } else {
                buffer.push_str(utf8);
            }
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
            } else if buffer.script() == harfrust::script::LATIN
                && buffer.direction() == harfrust::Direction::RightToLeft
            {
                // The SDK keeps logical-order Latin pairs inside RTL runs,
                // except when an active GPOS cursive lookup connects visually.
                if !gpos.as_ref().is_some_and(gpos_y::ActiveGpos::has_cursive) {
                    buffer.set_direction(harfrust::Direction::LeftToRight);
                }
            }

            Ok::<_, Error>(buffer)
        };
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
        let substitution = Features::substitution(&sk_font, run_script, options.language);
        let positioning = Features::positioning(&sk_font, run_script, options.language);
        let curs = Tag::new(b"curs");
        let cursive = rtl_script
            && positioning.selected.contains(&curs)
            && options
                .features
                .iter()
                .rev()
                .find(|f| f.tag == u32::from_be_bytes(*b"curs"))
                .is_none_or(|f| f.value != 0)
            && gpos.as_ref().is_some_and(gpos_y::ActiveGpos::has_cursive);
        if cursive {
            // HarfRust connects logical neighbours in the opposite order.
            // Apply these anchors once, after measuring the glyphs below.
            features.push(harfrust::Feature::new(
                harfrust::Tag::new(b"curs"),
                0,
                0..usize::MAX,
            ));
        }
        // The shaper falls back to other scripts, and the SDK does not.
        for (own, other) in [(&substitution, &positioning), (&positioning, &substitution)] {
            if own.selected.is_empty() {
                let unused = own.all.difference(&other.selected);
                features.extend(unused.map(|tag| {
                    let tag = harfrust::Tag::new(&tag.into_bytes());
                    harfrust::Feature::new(tag, 0, 0..usize::MAX)
                }));
            }
        }
        // Pairs of a `kern` table are applied in whole pixels afterwards.
        if !vertical && !positioning.selected.contains(&Tag::new(b"kern")) {
            let tag = harfrust::Tag::new(b"kern");
            features.push(harfrust::Feature::new(tag, 0, 0..usize::MAX));
        }
        if vertical {
            // `vrt2` supersedes `vert`, and `vkrn` replaces horizontal `kern`.
            let has_vrt2 = substitution.selected.contains(&Tag::new(b"vrt2"));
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
                let vert = harfrust::Tag::new(b"vert");
                let enabled = !has_vrt2 && substitution.selected.contains(&Tag::new(b"vert"));
                features.push(harfrust::Feature::new(
                    vert,
                    u32::from(enabled),
                    0..usize::MAX,
                ));
                if !enabled {
                    // An empty range keeps the shaper from replacing the
                    // characters with their presentation forms instead.
                    let nowhere = u32::MAX as usize - 2..u32::MAX as usize - 1;
                    features.push(harfrust::Feature::new(vert, 1, nowhere));
                }
            }
            // The shaper reserves these defaults for horizontal text.
            for tag in [b"rclt", b"calt", b"liga", b"clig", b"curs", b"dist"] {
                if options.features.iter().all(|f| ot_tag_bytes(f.tag) != *tag) {
                    let tag = harfrust::Tag::new(tag);
                    features.push(harfrust::Feature::new(tag, 1, 0..usize::MAX));
                }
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

        let buffer = make_buffer()?;
        let rtl = buffer.direction() == harfrust::Direction::RightToLeft;
        // The SDK reports signed vertical GPOS adjustments in y-up units.
        // Isolate the vkrn contribution so glyph metrics, marks, substitutions
        // and other positioning do not change sign.
        let plain = if vertical
            && features
                .iter()
                .any(|f| f.tag == harfrust::Tag::new(b"vkrn") && f.value != 0)
        {
            let mut neutral = features.clone();
            for f in &mut neutral {
                if f.tag == harfrust::Tag::new(b"vkrn") {
                    f.value = 0;
                }
            }
            Some(prepared.shape(&shaper, make_buffer()?, &neutral))
        } else {
            None
        };
        check_cancelled(options.control)?;
        let out_buf = prepared.shape(&shaper, buffer, &features);
        check_cancelled(options.control)?;
        let infos = out_buf.glyph_infos();
        let positions = out_buf.glyph_positions();
        let scale = options.font_size / face.metrics.units_per_em.max(1.0);
        let is_rtl_out = !vertical && rtl;

        let synthetic_vertical = vertical && sk_font.table_data(Tag::new(b"vmtx")).is_none();
        let coords: Vec<_> = face
            .norm_coords
            .iter()
            .copied()
            .map(skrifa::instance::NormalizedCoord::from_bits)
            .collect();
        let bold = options.style_flags & GLYPH_BOLD != 0;
        // Without any `vert` feature the presentation forms are used after all.
        let rotated = vertical && !substitution.all.contains(&Tag::new(b"vert"));
        let nominal = |ch: char| cmap.map(ch).map_or(0, skrifa::GlyphId::to_u32);
        let mut column_base = [0.; 2];
        let mut glyphs = Vec::with_capacity(infos.len());
        for (i, (info, pos)) in infos.iter().zip(positions.iter()).enumerate() {
            if i.is_multiple_of(64) {
                check_cancelled(options.control)?;
            }
            if source_marks && info.cluster == u32::MAX {
                continue;
            }
            let start = (info.cluster as usize).min(utf8.len());
            let mut glyph = info.glyph_id;
            if rotated
                && let Some(ch) = utf8[start..].chars().next()
                && script::vertical_form(ch).is_some_and(|form| nominal(form) == glyph)
            {
                glyph = nominal(ch);
            }
            let mut flags = GLYPH_SHAPED;
            if vertical {
                flags |= GLYPH_VERTICAL;
            }
            if glyph == 0 {
                flags |= GLYPH_MISSING;
            }
            let (advance_x, advance_y) = if vertical {
                let actual = pos.y_advance as f32;
                let nominal = plain
                    .as_ref()
                    .and_then(|p| p.glyph_positions().get(i))
                    .map_or(actual, |p| p.y_advance as f32);
                let painted = (nominal != 0.)
                    .then(|| self.painted_height(index, glyph, options.font_size, bold))
                    .flatten()
                    .map_or_else(
                        || {
                            if synthetic_vertical && nominal != 0. {
                                -options.font_size
                            } else {
                                nominal * scale
                            }
                        },
                        |height| -height,
                    );
                (0.0, painted + (nominal - actual) * scale)
            } else {
                (pos.x_advance as f32 * scale, pos.y_advance as f32 * scale)
            };
            // The shaper moves the origin of vertical glyphs. The SDK reports
            // positioning only, and applies the painted bearings in layout.
            let origin = if vertical {
                pixel_metrics::shaper_origin(&sk_font, GlyphId::new(info.glyph_id), &coords)
            } else {
                [0.; 2]
            };
            // An attached mark is placed from the origin of its base.
            let mut offset = [
                (pos.x_offset as f32 + origin[0]) * scale,
                (pos.y_offset as f32 + origin[1]) * scale,
            ];
            if vertical {
                if pos.y_advance != 0 {
                    // The shaper has moved the mark by the advance in the font.
                    let moved = advance_y - pos.y_advance as f32 * scale;
                    column_base = [origin[0] * scale, origin[1] * scale - moved];
                } else if (offset[0] != 0. || offset[1] != 0.)
                    && (pos.x_offset, pos.y_offset) != (0, 0)
                {
                    offset[0] += column_base[0] - origin[0] * scale;
                    offset[1] += column_base[1] - origin[1] * scale;
                }
            }
            glyphs.push(ShapedGlyph {
                start,
                end: utf8.len(),
                glyph,
                advance_x,
                advance_y,
                offset_x: offset[0],
                offset_y: offset[1],
                flags,
            });
        }

        // Convert harfrust visual RTL output back to logical cluster order (matching exr_shape).
        if is_rtl_out {
            glyphs.reverse();
        }
        // Compute tight cluster end byte offsets in logical order, then align
        // each shaped cluster to enclosing UAX #29 grapheme cluster boundaries.
        for i in (0..glyphs.len()).rev() {
            if i + 1 < glyphs.len() {
                if glyphs[i + 1].start == glyphs[i].start {
                    glyphs[i].end = glyphs[i + 1].end;
                } else {
                    glyphs[i].end = glyphs[i + 1].start.max(glyphs[i].start);
                }
            }
        }
        snap_clusters_to_graphemes(utf8, &mut glyphs);
        if source_marks {
            // A ligature can span multiple graphemes. Include its attached
            // marks in the union even when shaping retained scalar offsets.
            let mut remaining = glyphs.as_mut_slice();
            while let Some(first) = remaining.first() {
                let mut end = first.end;
                let start = first.start;
                let mut count = 1;
                while count < remaining.len() && remaining[count].start < end {
                    end = end.max(remaining[count].end);
                    count += 1;
                }
                let (cluster, tail) = remaining.split_at_mut(count);
                for g in cluster {
                    g.start = start;
                    g.end = end;
                }
                remaining = tail;
            }
        }

        if run_script == ot_tag(b'm', b'y', b'm', b'r') {
            reorder_myanmar_prebase(utf8, &sk_font, &mut glyphs);
        }
        mark_controls(utf8, &sk_font, face.space_glyph, &mut glyphs);
        // Hebrew shapers also ignore positioning for other scripts.
        if positioning.all.is_empty() || (hebrew && !positioning.own_script) {
            // Without anchors a mark keeps its own design position at the
            // pen. The shaper would otherwise stack its extents.
            for g in &mut glyphs {
                (g.offset_x, g.offset_y) = (0., 0.);
            }
        }
        // Shapers paint a missing separator with the glyph of a similar one,
        // and a bracket without its mirrored form as it is.
        let mirrors = !vertical && options.direction == Direction::Rtl;
        for g in &mut glyphs {
            let ch = utf8[g.start..].chars().next().unwrap_or_default();
            let mirrored = u32::from(ch);
            let mirrored = if mirrors {
                bidi_mirror(mirrored)
            } else {
                mirrored
            };
            let missing = (substitutes(ch) || mirrored != u32::from(ch))
                && char::from_u32(mirrored).is_some_and(|ch| nominal(ch) == 0);
            if g.flags & GLYPH_HIDDEN == 0 && missing {
                g.glyph = 0;
                g.flags |= GLYPH_MISSING;
                if vertical {
                    let height = self.painted_height(index, 0, options.font_size, bold);
                    g.advance_y = -height.unwrap_or(options.font_size);
                } else {
                    let metrics =
                        sk_font.glyph_metrics(Size::unscaled(), LocationRef::new(&coords));
                    let units = metrics.advance_width(GlyphId::NOTDEF);
                    g.advance_x = units.map_or(options.font_size, |units| units * scale);
                }
            }
        }
        // A missing mark has no advance either. Its base may be a ligature
        // spanning more than one source grapheme.
        let classes = gpos.as_ref().and_then(|positioning| {
            positioning
                .gdef
                .as_ref()?
                .glyph_class_def()
                .transpose()
                .ok()
                .flatten()
        });
        for cluster in glyphs.chunk_by_mut(|a, b| a.start == b.start) {
            let source = &utf8[cluster[0].start..cluster[0].end];
            let mut scalars = source.chars();
            let base = usize::from(scalars.next().is_some_and(|ch| !combining(ch)));
            let ligature = rtl_script
                && cluster.len() > 1
                && classes
                    .as_ref()
                    .is_some_and(|cd| cd.get(GlyphId::new(cluster[0].glyph)) == 2)
                && source.chars().any(combining);
            if ligature || scalars.all(|ch| combining(ch) || hidden(ch)) {
                for g in cluster.iter_mut().skip(base).filter(|g| g.glyph == 0) {
                    (g.advance_x, g.advance_y) = (0., 0.);
                    (g.offset_x, g.offset_y) = (0., 0.);
                }
            }
        }
        if is_rtl_out && !rtl_script {
            adjust_rtl_mark_offsets(&sk_font, &mut glyphs);
        }
        if fitted {
            self.fit_painted_advances(index, options.font_size, bold, !rtl_script, &mut glyphs)?;
        }
        if face.has_gpos_y_advance
            && let Some(gpos) = &gpos
        {
            gpos.apply_y_advance(scale, &mut glyphs);
        }
        if rtl_script && let Some(gpos) = &gpos {
            rtl::position(
                gpos,
                utf8,
                &mut glyphs,
                scale,
                cursive,
                hebrew && !positioning.own_script,
            );
        }

        poll_control(
            options.control,
            Stage::Shape,
            utf8.len() as u64,
            utf8.len() as u64,
        )?;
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

fn validate_layout_tables(font: &SkrifaFontRef<'_>) -> bool {
    let present = |tag: &[u8; 4]| font.table_data(Tag::new(tag)).is_some();
    (!present(b"GSUB")
        || font.gsub().is_ok_and(|g| {
            g.script_list().is_ok() && g.feature_list().is_ok() && g.lookup_list().is_ok()
        }))
        && (!present(b"GPOS")
            || font.gpos().is_ok_and(|g| {
                g.script_list().is_ok() && g.feature_list().is_ok() && g.lookup_list().is_ok()
            }))
        && (!present(b"GDEF")
            || font.gdef().is_ok_and(|g| {
                g.glyph_class_def().transpose().is_ok()
                    && g.mark_attach_class_def().transpose().is_ok()
                    && g.mark_glyph_sets_def().transpose().is_ok()
            }))
}

fn is_selector(ch: char) -> bool {
    matches!(ch as u32, 0xfe00..=0xfe0f | 0x000e_0100..=0x000e_01ef)
}

/// The composed glyph which a shaper would use for a mark and its starter.
fn composes(cmap: &skrifa::charmap::Charmap<'_>, starter: Option<char>, mark: char) -> bool {
    starter
        .and_then(|c| unicode_normalization::char::compose(c, mark))
        .and_then(|composed| cmap.map(composed))
        .is_some_and(|gid| gid.to_u32() != 0)
}

/// Separators which shapers replace in a font without them.
fn substitutes(ch: char) -> bool {
    matches!(
        ch,
        '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{2011}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// Whether a shaper keeps a scalar in the cluster in front of it.
pub(crate) fn extends(ch: char) -> bool {
    combining(ch) || is_selector(ch) || matches!(ch, '\u{200c}' | '\u{200d}')
}

/// Whether a scalar attaches to the text in front of it.
fn combining(ch: char) -> bool {
    unicode_normalization::char::is_combining_mark(ch)
}

/// Align shaped glyph `[start, end)` ranges to enclosing UAX #29 extended
/// grapheme cluster boundaries so combining marks and joiners (e.g. ZWNJ/ZWJ)
/// share their owning grapheme span even when HarfRust keeps them separate.
fn snap_clusters_to_graphemes(utf8: &str, glyphs: &mut [ShapedGlyph]) {
    if glyphs.is_empty() || utf8.is_empty() {
        return;
    }
    let mut edges: Vec<usize> = GraphemeClusterSegmenter::new().segment_str(utf8).collect();
    if edges.first().copied() != Some(0) {
        edges.insert(0, 0);
    }
    if edges.last().copied() != Some(utf8.len()) {
        edges.push(utf8.len());
    }
    for g in glyphs {
        let s_idx = edges.partition_point(|&e| e <= g.start).saturating_sub(1);
        g.start = edges[s_idx];
        let e_idx = edges.partition_point(|&e| e < g.end);
        g.end = edges.get(e_idx).copied().unwrap_or(utf8.len());
        if g.end <= g.start && s_idx + 1 < edges.len() {
            g.end = edges[s_idx + 1];
        }
    }
}

/// Some shapers split a noncanonical sequence of post-base and pre-base
/// vowels into multiple syllables. Within one grapheme restore nominal
/// pre-base vowels to the left, preserving positioning and mark order.
/// The base may already have a GSUB alternate. Leave substituted marks,
/// stacked consonants and reordered runs untouched.
fn reorder_myanmar_prebase(text: &str, font: &SkrifaFontRef<'_>, glyphs: &mut [ShapedGlyph]) {
    let cmap = font.charmap();
    let mut ordered = Vec::new();
    let pre = |ch: char| matches!(ch, '\u{1031}' | '\u{1084}');
    for group in glyphs.chunk_by_mut(|a, b| a.start == b.start) {
        if group.len() < 2 {
            continue;
        }
        let Some(cluster) = text.get(group[0].start..group[0].end) else {
            continue;
        };
        if !cluster.contains(pre)
            || !matches!(
                cluster.chars().next(),
                Some('\u{1000}'..='\u{102a}' | '\u{1050}'..='\u{1055}' | '\u{1075}'..='\u{1081}')
            )
            || cluster
                .chars()
                .skip(1)
                .any(|ch| !matches!(ch,'\u{102b}'..='\u{1038}'|'\u{1083}'..='\u{1086}'))
            || cluster.chars().count() != group.len()
            || !cluster
                .chars()
                .zip(group.iter())
                .skip(1)
                .all(|(ch, g)| cmap.map(ch).is_some_and(|gid| gid.to_u32() == g.glyph))
        {
            continue;
        }
        ordered.clear();
        for before_base in [true, false] {
            ordered.extend(
                cluster
                    .chars()
                    .zip(group.iter())
                    .filter_map(|(ch, g)| (pre(ch) == before_base).then_some(*g)),
            );
        }
        group.copy_from_slice(&ordered);
    }
}

/// Scalars without ink or advance of their own.
pub(crate) fn hidden(c: char) -> bool {
    use icu_properties::props::GraphemeClusterBreak as Class;
    let class = CodePointMapData::<Class>::new().get(c);
    (matches!(class, Class::Control | Class::CR | Class::LF) && c != '\t')
        || is_selector(c)
        || matches!(
            u32::from(c),
            0x034f | 0x200c | 0x200d | 0x000e_0020..=0x000e_007f
        )
}

fn mark_controls(
    utf8: &str,
    font: &SkrifaFontRef<'_>,
    space_glyph: u32,
    glyphs: &mut [ShapedGlyph],
) {
    let cmap = font.charmap();
    for cluster in glyphs.chunk_by_mut(|a, b| a.start == b.start) {
        let first = cluster[0];
        let source = &utf8[first.start..first.end];
        if !source.chars().any(hidden) {
            continue;
        }
        if source.chars().all(hidden) {
            for glyph in cluster {
                glyph.flags = (glyph.flags & !GLYPH_MISSING) | GLYPH_HIDDEN;
                (glyph.advance_x, glyph.advance_y) = (0., 0.);
                (glyph.offset_x, glyph.offset_y) = (0., 0.);
            }
            continue;
        }
        // Mixed cluster (e.g. Arabic/Indic base + ZWJ/ZWNJ): HarfRust replaces
        // surviving default-ignorable scalars with a zero-advance space glyph
        // (or zero-advance mapped control glyph).
        let mut hidden_gids = Vec::new();
        for ch in source.chars().filter(|&c| hidden(c)) {
            if let Some(gid) = cmap.map(ch) {
                hidden_gids.push(gid.to_u32());
            }
        }
        for glyph in cluster {
            if glyph.advance_x == 0.
                && glyph.advance_y == 0.
                && (glyph.flags & GLYPH_VERTICAL != 0
                    || (glyph.offset_x == 0. && glyph.offset_y == 0.))
                && (glyph.glyph == 0
                    || (space_glyph != 0 && glyph.glyph == space_glyph)
                    || hidden_gids.contains(&glyph.glyph))
            {
                // A vertical space placeholder can still carry the font's
                // vertical origin. Hidden controls have no painted position.
                glyph.flags = (glyph.flags & !GLYPH_MISSING) | GLYPH_HIDDEN;
                (glyph.offset_x, glyph.offset_y) = (0., 0.);
            }
        }
    }
}

/// Convert visual-order RTL mark offsets (relative to base origin in HarfRust's
/// visual output `[..., mark, base, ...]`) to logical-pen offsets (relative to
/// the pen after the base's advance in EXReader's logical output `[base, mark]`).
fn adjust_rtl_mark_offsets(font: &SkrifaFontRef<'_>, glyphs: &mut [ShapedGlyph]) {
    let gdef_classes = font
        .gdef()
        .ok()
        .and_then(|g| g.glyph_class_def().transpose().ok().flatten());
    for cluster in glyphs.chunk_by_mut(|a, b| a.start == b.start) {
        let mut prior_advance_x = 0.0f32;
        for glyph in cluster {
            if (glyph.flags & GLYPH_HIDDEN) != 0 {
                continue;
            }
            let is_gdef_mark = gdef_classes.as_ref().is_some_and(|cd| {
                u16::try_from(glyph.glyph).is_ok_and(|id| cd.get(skrifa::GlyphId16::new(id)) == 3)
            });
            if prior_advance_x != 0.0
                && glyph.advance_x == 0.0
                && (is_gdef_mark || glyph.offset_x != 0.0 || glyph.offset_y != 0.0)
            {
                glyph.offset_x -= prior_advance_x;
            }
            prior_advance_x += glyph.advance_x;
        }
    }
}

fn read_be_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_be_bytes(bytes))
}

fn read_be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

struct SegmentPen<'a, 'c> {
    start: Option<(f64, f64)>,
    segments: Vec<PathSegment>,
    control: Option<&'a Control<'c>>,
    error: Option<Error>,
}
impl SegmentPen<'_, '_> {
    fn push(&mut self, segment: PathSegment) {
        if self.error.is_some() {
            return;
        }
        if self.segments.len() >= 1_048_576 {
            self.error = Some(Error::limit("Glyph outline exceeds path segment limit"));
        } else if self.segments.len().is_multiple_of(64)
            && let Err(error) = check_cancelled(self.control)
        {
            self.error = Some(error);
        } else {
            self.segments.push(segment);
        }
    }
}
impl OutlinePen for SegmentPen<'_, '_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = Some((f64::from(x), f64::from(y)));
        self.push(PathSegment::move_to(f64::from(x), f64::from(y)));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.push(PathSegment::line_to(f64::from(x), f64::from(y)));
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.push(PathSegment::quad_to(
            f64::from(cx0),
            f64::from(cy0),
            f64::from(x),
            f64::from(y),
        ));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.push(PathSegment::cubic_to(
            f64::from(cx0),
            f64::from(cy0),
            f64::from(cx1),
            f64::from(cy1),
            f64::from(x),
            f64::from(y),
        ));
    }
    fn close(&mut self) {
        if let Some((x, y)) = self.start.take()
            && let Some(last) = self.segments.last()
        {
            let i = match last.verb {
                crate::graphics::PathVerb::Quad => 1,
                crate::graphics::PathVerb::Cubic => 2,
                _ => 0,
            };
            if last.points[i] != crate::graphics::PathPoint::new(x, y) {
                self.push(PathSegment::line_to(x, y));
            }
        }
        self.push(PathSegment::close());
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

/// Footprint of the owned break records and their replacement strings.
pub fn hyphenation_memory_size(items: &[HyphenBreak]) -> usize {
    size_of::<Vec<HyphenBreak>>()
        + std::mem::size_of_val(items)
        + items
            .iter()
            .map(|item| item.before.capacity() + item.after.capacity())
            .sum::<usize>()
}

/// Callback signature for basic hyphen break providers (`exr_hyphenate_fn`).
pub type HyphenProviderFn =
    Arc<dyn Fn(&str, &str, &mut [u8], Option<&Control<'_>>) -> Result<()> + Send + Sync>;

/// Callback signature for discretionary hyphen break providers (`exr_hyphenate_discretionary_fn`).
pub type HyphenDiscretionaryFn =
    Arc<dyn Fn(&str, &str, Option<&Control<'_>>) -> Result<Vec<HyphenBreak>> + Send + Sync>;

mod patterns;
use patterns::PatternDict;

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
    provider_guard: Mutex<()>,
    auto_default: bool,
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
            provider_guard: Mutex::new(()),
            auto_default: false,
            backend: HyphenBackend::Callback(cb),
            memory_bytes: 0,
        }
    }

    /// Create a hyphenator backed by a discretionary replacement callback.
    pub fn from_discretionary(cb: HyphenDiscretionaryFn) -> Self {
        Self {
            provider_guard: Mutex::new(()),
            auto_default: false,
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
        Self::from_patterns_with_control(inputs, byte_budget, case_policy, None)
    }

    /// Compile multiple pattern dictionaries with cancellable progress reporting.
    pub fn from_patterns_with_control(
        inputs: &[HyphenPatternInput],
        byte_budget: usize,
        case_policy: HyphenCasePolicy,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::compile_patterns(inputs, byte_budget, case_policy, control, false)
    }

    /// Compile for the C SDK. It distinguishes unsupported raw TeX
    /// directives from malformed pattern syntax, whereas the native Rust
    /// constructor reports format errors for both.
    pub fn from_sdk_patterns(
        inputs: &[HyphenPatternInput],
        byte_budget: usize,
        case_policy: HyphenCasePolicy,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::compile_patterns(inputs, byte_budget, case_policy, control, true)
    }

    fn compile_patterns(
        inputs: &[HyphenPatternInput],
        byte_budget: usize,
        case_policy: HyphenCasePolicy,
        control: Option<&Control<'_>>,
        sdk_errors: bool,
    ) -> Result<Self> {
        check_cancelled(control)?;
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
                return Err(if sdk_errors {
                    Error::limit("HYPHENMIN exceeds 64")
                } else {
                    Error::argument("HYPHENMIN exceeds 64")
                });
            }
            let key = patterns::language(&input.language)?;
            if dicts.contains_key(&key) {
                return Err(Error::argument("Duplicate hyphenation language"));
            }
            let dict = PatternDict::parse(input, &key, control, &mut mem, budget, sdk_errors)?;
            dicts.insert(key, dict);
        }
        Ok(Self {
            provider_guard: Mutex::new(()),
            auto_default: false,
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
        Self::builtin_with_control(left_min, right_min, false, None)
    }

    /// Compile the built-in dictionary with cancellation and an optional CSS default.
    pub fn builtin_with_control(
        left_min: u32,
        right_min: u32,
        auto_default: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let input = HyphenPatternInput {
            language: "en".to_owned(),
            patterns: include_str!("../data/hyph-en-us.pat.txt").to_owned(),
            left_min: if left_min == 0 { 3 } else { left_min },
            right_min: if right_min == 0 { 3 } else { right_min },
        };
        let mut h =
            Self::from_patterns_with_control(&[input], 0, HyphenCasePolicy::Literal, control)?;
        h.auto_default = auto_default;
        Ok(h)
    }

    /// Load the English dictionary with optional automatic hyphenation of undeclared styles.
    pub fn builtin_with_defaults(
        left_min: u32,
        right_min: u32,
        auto_default: bool,
    ) -> Result<Self> {
        Self::builtin_with_control(left_min, right_min, auto_default, None)
    }

    /// Whether this dictionary opts into automatic breaking for undeclared styles.
    pub fn auto_default(&self) -> bool {
        self.auto_default
    }

    pub(crate) fn native_patterns(&self) -> bool {
        matches!(&self.backend, HyphenBackend::Patterns { .. })
    }

    pub(crate) fn bitmap_provider(&self) -> bool {
        matches!(&self.backend, HyphenBackend::Callback(_))
    }

    /// Whether a break may change the spelling of a word.
    pub(crate) fn rewrites(&self) -> bool {
        match &self.backend {
            HyphenBackend::Callback(_) => false,
            HyphenBackend::Discretionary(_) => true,
            HyphenBackend::Patterns { dicts, .. } => dicts.values().any(PatternDict::rewrites),
        }
    }

    pub(crate) fn directional_rewrites(&self, lang: &str) -> bool {
        matches!(&self.backend, HyphenBackend::Patterns{dicts,..} if find_pattern_dict(dicts,lang).is_some_and(|d|d.directional_rewrite))
    }

    /// A host may change its discretionary choices between a bidi trial and
    /// actual layout. Require a stable spelling before committing a break
    /// that could change directional resolution, then validate its replay.
    pub(crate) fn layout_breaks(
        &self,
        language: &str,
        word: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<HyphenBreak>> {
        let mut prior = self.query(language, word, control)?;
        if !matches!(&self.backend,HyphenBackend::Discretionary(_)) ||
            !prior.iter().any(|b| b.before.chars().chain(b.after.chars()).any(|ch|matches!(ch as u32,0x590..=0x8ff|0x202a..=0x202e|0x2066..=0x2069|0xfb1d..=0xfdff|0xfe70..=0xfefc))){
            return Ok(prior);
        }
        for _ in 1..8 {
            let next = self.query(language, word, control)?;
            if next == prior {
                let replay = self.query(language, word, control)?;
                if replay != next {
                    return Err(Error::format(
                        "Discretionary spelling changed during layout",
                    ));
                }
                return Ok(replay);
            }
            prior = next;
        }
        Err(Error::limit("Discretionary spelling did not converge"))
    }

    /// Check whether a language or one of its parents has rules.
    pub fn supports_language(&self, language: &str) -> bool {
        match &self.backend {
            HyphenBackend::Patterns { dicts, .. } => find_pattern_dict(dicts, language).is_some(),
            _ => true,
        }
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
        let language = patterns::language(language)?;
        if word.is_empty() {
            return Ok(Vec::new());
        }
        let boundaries = text_analyze(word)?;
        let guard = || {
            self.provider_guard
                .try_lock()
                .map_err(|_| Error::argument("Reentrant hyphenation provider"))
        };
        let mut items = match &self.backend {
            HyphenBackend::Callback(cb) => {
                let _guard = guard()?;
                let mut bitmap = vec![0; word.len() + 1];
                cb(&language, word, &mut bitmap, control)?;
                if bitmap.iter().enumerate().any(|(pos, &v)| {
                    v > 1 || v == 1 && pos < word.len() && !word.is_char_boundary(pos)
                }) {
                    return Err(Error::format("Invalid provider hyphenation bitmap"));
                }
                grapheme_indices(word)
                    .filter_map(|(point, _)| {
                        (point > 0
                            && point < word.len()
                            && bitmap[point] == 1
                            && (boundaries[point] & BOUNDARY_GLUE) == 0)
                            .then_some(HyphenBreak {
                                point,
                                start: point,
                                end: point,
                                before: String::new(),
                                after: String::new(),
                            })
                    })
                    .collect()
            }
            HyphenBackend::Discretionary(cb) => {
                let _guard = guard()?;
                cb(&language, word, control)?
            }
            HyphenBackend::Patterns { dicts, case_policy } => {
                let Some(d) = find_pattern_dict(dicts, &language) else {
                    return Ok(Vec::new());
                };
                d.query(&language, word, &boundaries, *case_policy, control)?
            }
        };
        check_cancelled(control)?;
        patterns::validate(word, &boundaries, &mut items)?;
        Ok(items)
    }

    /// Compute the break-opportunity bitmap (`word.len() + 1` bytes, `exr_hyphenator_breaks`).
    pub fn breaks(
        &self,
        language: &str,
        word: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<u8>> {
        let items = self.query(language, word, control)?;
        let mut out = vec![0u8; word.len() + 1];
        for item in items {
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
        let Some((parent, _)) = tag.rsplit_once('-') else {
            break;
        };
        // RFC 4647 lookup removes a trailing extension singleton with its subtag.
        if parent.len() == 1 {
            break;
        }
        if parent.len() >= 2 && parent.as_bytes()[parent.len() - 2] == b'-' {
            tag = parent[..parent.len() - 2].to_owned();
        } else {
            tag = parent.to_owned();
        }
    }
    None
}
