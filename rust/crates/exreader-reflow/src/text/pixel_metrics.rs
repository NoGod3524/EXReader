// SPDX-License-Identifier: MIT
//! Metrics of a glyph as it is loaded for painting at one character size:
//! an embedded bitmap when the face has a strike for the size, otherwise the
//! grid-fitted outline. Positioning deltas keep their unrounded scale.
use super::{
    FaceInput, FontBytes, FontSet, GLYPH_HIDDEN, MAX_SHAPE_CACHE_ENTRIES, Result, ShapedGlyph,
    embolden_strength, read_be_u16,
};
use exreader_core::error::Error;
use skrifa::{
    DrawMemory, Font, FontRef, GlyphId, HintOptions, MetadataProvider, PathSink, ScalerFont, Tag,
    attribute::Style,
    font::{Blob, TableFunction},
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{
        DrawSettings, OutlinePen, Target,
        autohint::{GlyphStyle, GlyphStyles, Scale, UnscaledStyleMetrics},
    },
    raw::{
        TableProvider,
        tables::bitmap::{BitmapContent, BitmapDataFormat, BitmapMetrics, BitmapSize},
        tables::glyf::{CompositeGlyphFlags, Glyph, bytecode::Opcode, is_hint_reliant},
        types::Fixed,
    },
};
use std::{collections::HashMap, ops::Range, sync::Arc};

/// Components read for one glyph, including nested composites.
const MAX_BITMAP_PARTS: u32 = 256;

/// An embedded bitmap expanded to one coverage byte per pixel.
pub(crate) struct Embedded {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) data: Vec<u8>,
    advance: f32,
    vertical: [i32; 3],
}

impl Embedded {
    /// Repeat every pixel to the right and upwards for a synthetic weight.
    /// The weight is a whole number of pixels, and at least one to the right.
    pub(crate) fn embolden(&mut self, size: f32) {
        if self.data.is_empty() {
            return;
        }
        let up = embolden_strength(size) as usize;
        let right = up.max(1);
        let (w, h) = (self.width as usize, self.height as usize);
        let mut data = vec![0; (w + right) * (h + up)];
        for (i, &value) in self.data.iter().enumerate() {
            for y in i / w..=i / w + up {
                let at = y * (w + right) + i % w;
                for pixel in &mut data[at..=at + right] {
                    *pixel = value.max(*pixel);
                }
            }
        }
        self.data = data;
        self.width += right as u32;
        self.height += up as u32;
        self.top += i32::from(up as u16);
    }
}

/// Whether the vertical extent of a hinted outline comes from its own
/// program, from automatic fitting, or from the CFF hints.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Program {
    Bytecode,
    Automatic,
    Postscript,
}

type ScalerKey = (usize, u32);

/// Sizes of fonts which are measured or painted at the same time.
const MAX_SCALERS: usize = 4;

// Faces (including their collection index and variation instance) are
// immutable for the lifetime of this font set.
#[derive(Default)]
pub(super) struct Widths {
    scalers: Vec<(ScalerKey, Option<Arc<ScalerFont>>)>,
    tt_instances: Vec<(ScalerKey, Option<Arc<crate::render::tt_hint::TtInstance>>)>,
    diag_faces: HashMap<usize, bool>,
    // One immutable location per face. Cache unsuccessful encodings too.
    native_gvar: HashMap<usize, Option<Arc<Vec<u8>>>>,
    /// Faces which share their automatic rules between all sizes.
    automatic: HashMap<usize, Font>,
    /// Scripts of the mapped glyphs of such a face, and the rules of a script.
    styles: HashMap<usize, MappedStyles>,
    scripts: HashMap<(usize, usize), UnscaledStyleMetrics>,
    advances: HashMap<(usize, u32, u32, bool), f32>,
    columns: HashMap<(usize, u32, u32), Option<ColumnGlyph>>,
    origins: HashMap<(usize, u32), bool>,
}

/// Fitted metrics of an upright glyph in a column, in pixels.
#[derive(Clone, Copy)]
pub(crate) struct ColumnGlyph {
    /// Offset from the column axis and pen to the horizontal origin.
    pub origin: [f32; 2],
    /// Start and end of the ink behind the pen.
    pub ink: [f32; 2],
}

struct MappedStyles {
    styles: GlyphStyles,
    // A glyph may be shared by multiple scripts. Keep both mapping
    // presence (line metrics) and non-CJK coverage (Latin auto-hinting).
    non_cjk: HashMap<GlyphId, bool>,
}

impl MappedStyles {
    fn new(font: &FontRef<'_>) -> Self {
        let mut non_cjk = HashMap::new();
        for (ch, gid) in font.charmap().mappings() {
            *non_cjk.entry(gid).or_insert(false) |= !is_cjk_codepoint(ch);
        }
        Self {
            styles: GlyphStyles::new(&font.outline_glyphs()),
            non_cjk,
        }
    }

    fn get(&self, gid: GlyphId, non_cjk_only: bool) -> Option<GlyphStyle> {
        if *self.non_cjk.get(&gid)? || !non_cjk_only {
            self.styles.get(gid)
        } else {
            None
        }
    }
}

impl Widths {
    fn diagonal(&mut self, index: usize, font: &FontRef<'_>) -> bool {
        *self.diag_faces.entry(index).or_insert_with(|| {
            use crate::render::tt_hint::has_diagonal_vector_ops;
            has_diagonal_vector_ops(font.fpgm().unwrap_or_default())
                || has_diagonal_vector_ops(font.prep().unwrap_or_default())
        })
    }

    fn scaler(&mut self, index: usize, face: &Face<'_>, size: f32) -> Option<Arc<ScalerFont>> {
        let key = (index, size.to_bits());
        if let Some(at) = self.scalers.iter().position(|(own, _)| *own == key) {
            return self.scalers[at].1.clone();
        }
        let scaler = self.create_scaler(index, face, size).map(Arc::new);
        if self.scalers.len() >= MAX_SCALERS {
            self.scalers.remove(0);
        }
        self.scalers.push((key, scaler.clone()));
        scaler
    }

    fn tt_instance(
        &mut self,
        index: usize,
        face: &Face<'_>,
        size: f32,
    ) -> Option<Arc<crate::render::tt_hint::TtInstance>> {
        let key = (index, size.to_bits());
        if let Some(at) = self.tt_instances.iter().position(|(own, _)| *own == key) {
            return self.tt_instances[at].1.clone();
        }
        let ppem = scaled_size(&face.font, size);
        let inst =
            crate::render::tt_hint::TtInstance::from_font_ref(&face.font, &face.coords, ppem)
                .map(Arc::new);
        if self.tt_instances.len() >= MAX_SCALERS {
            self.tt_instances.remove(0);
        }
        self.tt_instances.push((key, inst.clone()));
        inst
    }

    /// Grid fitting used to paint a face at one character size.
    fn create_scaler(&mut self, index: usize, face: &Face<'_>, size: f32) -> Option<ScalerFont> {
        let ppem = scaled_size(&face.font, size);
        let varied = |font: Font| {
            (font.instance_builder())
                .normalized_coords(face.coords.iter().copied())
                .build()
        };
        let (font, options) = if program(&face.font) == Program::Automatic {
            // Only mapped glyphs are fitted by the rules of their script, and
            // glyphs which are the result of a substitution are not.
            let known = self.automatic.get(&index).cloned();
            let font = if let Some(font) = known {
                font
            } else {
                let font = varied(replaced(face.input, vec![(*b"GSUB", Vec::new())], None)?);
                self.automatic.insert(index, font.clone());
                font
            };
            (font, HintOptions::auto())
        } else {
            let font = varied(interpreter_font(face, ppem, Vec::new(), None)?);
            (font, HintOptions::interpreter())
        };
        let scaler = ScalerFont::hinted(font, ppem, options);
        scaler.hinting_error().is_none().then_some(scaler)
    }

    /// Automatic fitting stretches a script until its small letters end on a
    /// whole pixel. Vertical metrics follow this factor.
    fn stretched(
        &mut self,
        index: usize,
        face: &Face<'_>,
        gid: GlyphId,
        ppem: f32,
        factor: i64,
    ) -> i64 {
        let style = self
            .styles
            .entry(index)
            .or_insert_with(|| MappedStyles::new(&face.font))
            .get(gid, false);
        let Some(class) = style.and_then(GlyphStyle::style_class) else {
            return factor;
        };
        let script = (self.scripts.entry((index, class.index)))
            .or_insert_with(|| UnscaledStyleMetrics::new(&face.font, &face.coords, class));
        let units = (face.font.head()).map_or(1, |head| i32::from(head.units_per_em().max(1)));
        let group = class.script.group;
        let scale = Scale::new(ppem, units, Style::Normal, Target::default(), group);
        i64::from(script.scale(scale).scale.y_scale)
    }

    fn moves_origins(&mut self, index: usize, face: &Face<'_>, size: f32) -> bool {
        if program(&face.font) != Program::Bytecode {
            return false;
        }
        let key = (index, size.to_bits());
        if let Some(&moves) = self.origins.get(&key) {
            return moves;
        }
        if self.origins.len() >= MAX_SHAPE_CACHE_ENTRIES {
            self.origins.clear();
        }
        let moves = hints_origins(face, scaled_size(&face.font, size)).unwrap_or(false);
        self.origins.insert(key, moves);
        moves
    }
}

/// A face as the scalers read it.
struct Face<'a> {
    input: &'a FaceInput,
    font: FontRef<'a>,
    /// Empty at the default location.
    coords: Vec<NormalizedCoord>,
}

/// Bounds of all control points, as an outline reports its control box.
#[derive(Default)]
struct Bounds {
    any: bool,
    min: [f32; 2],
    max: [f32; 2],
}
impl Bounds {
    fn add(&mut self, x: f32, y: f32) {
        if !self.any {
            (self.min, self.max, self.any) = ([x, y], [x, y], true);
        }
        for (i, v) in [x, y].into_iter().enumerate() {
            self.min[i] = self.min[i].min(v);
            self.max[i] = self.max[i].max(v);
        }
    }
}
impl PathSink for Bounds {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.add(a, b);
        self.add(x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.add(ax, ay);
        self.add(bx, by);
        self.add(x, y);
    }
    fn close(&mut self) {}
}

/// Draws an unhinted outline into the same bounds.
struct Pen<'a>(&'a mut Bounds);
impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to(a, b, x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.curve_to(ax, ay, bx, by, x, y);
    }
    fn close(&mut self) {}
}

fn length(font: &FontRef<'_>, tag: [u8; 4]) -> usize {
    font.table_data(Tag::new(&tag))
        .map_or(0, |t| t.as_bytes().len())
}

/// Character sizes first enter the scaler in 26.6 format.
pub(super) fn quantized(size: f32) -> f32 {
    (size * 64.).round() / 64.
}

fn program(font: &FontRef<'_>) -> Program {
    if length(font, *b"glyf") == 0 || length(font, *b"loca") == 0 {
        return Program::Postscript;
    }
    // A short prep table alone (up to seven bytes) does not select the
    // native interpreter.
    if length(font, *b"fpgm") != 0 || length(font, *b"prep") > 7 {
        Program::Bytecode
    } else {
        Program::Automatic
    }
}

/// The strike selected by a character size whose nearest pixel size it has.
fn square(strike: &BitmapSize) -> bool {
    strike.ppem_x() == strike.ppem_y() && strike.ppem_y() != 0
}

/// Character sizes with embedded bitmaps. Color strikes are scaled to any
/// size, and the metrics are those of the outlines.
pub(super) fn strike_sizes(font: &FontRef<'_>) -> Arc<[u8]> {
    font.eblc().map_or_else(
        |_| Arc::default(),
        |table| {
            let sizes = table.bitmap_sizes().iter();
            sizes
                .filter(|s| square(s))
                .map(BitmapSize::ppem_y)
                .collect()
        },
    )
}

fn strike(font: &FontRef<'_>, size: f32) -> Option<BitmapSize> {
    let ppem = quantized(size).round();
    font.eblc()
        .ok()?
        .bitmap_sizes()
        .iter()
        .find(|s| square(s) && (f32::from(s.ppem_y()) - ppem).abs() < 0.5)
        .copied()
}

/// The strike of a face without outlines, which is the smallest one that
/// covers the size or else the largest one.
fn color_strike(font: &FontRef<'_>, size: f32) -> Option<BitmapSize> {
    let table = font.cblc().ok()?;
    let used = || table.bitmap_sizes().iter().filter(|s| s.ppem_y() > 0);
    let strike = (used().filter(|s| f32::from(s.ppem_y()) >= size))
        .min_by_key(|s| s.ppem_y())
        .or_else(|| used().max_by_key(|s| s.ppem_y()))?;
    Some(*strike)
}

/// Offset of an image from the column axis and pen. Images without vertical
/// metrics are centered.
fn color_origin(font: &FontRef<'_>, gid: GlyphId, size: f32, height: f32) -> Option<[f32; 2]> {
    let strike = color_strike(font, size)?;
    let location = strike.location(font.cblc().ok()?.offset_data(), gid).ok()?;
    if location.is_empty() {
        return None;
    }
    let scale = size / f32::from(strike.ppem_y());
    Some(match font.cbdt().ok()?.data(&location).ok()?.metrics {
        BitmapMetrics::Big(m) => [
            f32::from(i16::from(m.vert_bearing_x()) - i16::from(m.hori_bearing_x())) * scale,
            -f32::from(i16::from(m.vert_bearing_y()) + i16::from(m.hori_bearing_y())) * scale,
        ],
        BitmapMetrics::Small(m) => [
            -(f32::from(m.bearing_x()) + f32::from(m.width()) / 2.) * scale,
            -f32::from(m.bearing_y()) * scale - (height - f32::from(m.height()) * scale) / 2.,
        ],
    })
}

/// Ascent and descent of a face without outlines.
fn bitmap_line(font: &FontRef<'_>, size: f32) -> Option<(f32, f32)> {
    let strike = color_strike(font, size)?;
    let line = &strike.hori;
    let (above, below) = (line.max_before_bl(), line.min_after_bl());
    let pixels = i16::from(strike.ppem_y());
    // Many fonts leave these fields empty or drop the sign of the descent.
    let (ascent, descent) = match (line.ascender(), line.descender()) {
        (0, 0) if (above, below) != (0, 0) => (i16::from(above), i16::from(below)),
        (0, 0) => (pixels, 0),
        (ascent, descent @ 1..) if below < 0 => (i16::from(ascent), -i16::from(descent)),
        (ascent, descent) => (i16::from(ascent), i16::from(descent)),
    };
    let descent = if ascent == descent {
        ascent - pixels
    } else {
        descent
    };
    let scale = size / f32::from(strike.ppem_y());
    Some((f32::from(ascent) * scale, f32::from(-descent) * scale))
}

/// The pixel size at which metrics are scaled. Only native TrueType hinting
/// honours head.flags bit 3.
fn scaled_size(font: &FontRef<'_>, size: f32) -> f32 {
    let ppem = quantized(size);
    let integer = program(font) == Program::Bytecode
        && font.head().is_ok_and(|head| head.flags().bits() & 8 != 0);
    if integer || strike(font, size).is_some() {
        ppem.round()
    } else {
        ppem
    }
}

fn embedded(font: &FontRef<'_>, strike: &BitmapSize, gid: GlyphId) -> Option<Embedded> {
    embedded_part(font, strike, gid, &mut { MAX_BITMAP_PARTS })
}

fn embedded_part(
    font: &FontRef<'_>,
    strike: &BitmapSize,
    gid: GlyphId,
    budget: &mut u32,
) -> Option<Embedded> {
    *budget = budget.checked_sub(1)?;
    if !matches!(strike.bit_depth(), 1 | 2 | 4 | 8) {
        return None;
    }
    let table = font.eblc().ok()?.offset_data();
    let location = strike.location(table, gid).ok()?;
    if location.is_empty() {
        return None;
    }
    let source = font.ebdt().ok()?.data(&location).ok()?;
    let (height, width, left, top, advance, vertical) = match source.metrics {
        BitmapMetrics::Small(m) => (
            m.height(),
            m.width(),
            m.bearing_x(),
            m.bearing_y(),
            m.advance(),
            [0; 3],
        ),
        BitmapMetrics::Big(m) => (
            m.height(),
            m.width(),
            m.hori_bearing_x(),
            m.hori_bearing_y(),
            m.hori_advance(),
            [
                i32::from(m.vert_bearing_x()),
                i32::from(m.vert_bearing_y()),
                i32::from(m.vert_advance()),
            ],
        ),
    };
    let (columns, rows) = (usize::from(width), usize::from(height));
    let mut data = vec![0; columns * rows];
    match source.content {
        BitmapContent::Data(format, bytes) => {
            let bits = usize::from(strike.bit_depth());
            let pitch = match format {
                BitmapDataFormat::ByteAligned => (columns * bits).next_multiple_of(8),
                BitmapDataFormat::BitAligned => columns * bits,
                BitmapDataFormat::Png => return None,
            };
            let full = (1_u32 << bits) - 1;
            for (i, pixel) in data.iter_mut().enumerate() {
                let at = i / columns * pitch + i % columns * bits;
                let value = (u32::from(*bytes.get(at / 8)?) >> (8 - bits - at % 8)) & full;
                *pixel = (value * 255 / full) as u8;
            }
        }
        BitmapContent::Composite(parts) => {
            for part in parts {
                let piece = embedded_part(font, strike, part.glyph_id().into(), budget)?;
                for (i, &value) in piece.data.iter().enumerate() {
                    let (x, y) = (i as u32 % piece.width, i as u32 / piece.width);
                    let column = usize::try_from(i32::from(part.x_offset()) + x.cast_signed());
                    let row = usize::try_from(i32::from(part.y_offset()) + y.cast_signed());
                    if let (Ok(column), Ok(row)) = (column, row)
                        && column < columns
                        && row < rows
                    {
                        data[row * columns + column] |= value;
                    }
                }
            }
        }
    }
    Some(Embedded {
        width: u32::from(width),
        height: u32::from(height),
        left: i32::from(left),
        top: i32::from(top),
        data,
        advance: f32::from(advance),
        vertical,
    })
}

/// A table inside of the bytes of a font.
struct Table(FontBytes, Range<usize>);

impl AsRef<[u8]> for Table {
    fn as_ref(&self) -> &[u8] {
        self.0.get(self.1.clone()).unwrap_or_default()
    }
}

/// The font of a source with some of its tables replaced.
fn replaced(
    source: &FaceInput,
    tables: Vec<([u8; 4], Vec<u8>)>,
    gvar: Option<Arc<Vec<u8>>>,
) -> Option<Font> {
    let font = FontRef::from_index(&source.data, source.collection_index()).ok()?;
    let mut found = HashMap::new();
    for record in font.table_directory().table_records() {
        let start = record.offset() as usize;
        let range = start..start.checked_add(record.length() as usize)?;
        found
            .entry(record.tag())
            .or_insert_with(|| (source.data.clone(), range));
    }
    for (tag, bytes) in tables {
        let range = 0..bytes.len();
        found.insert(Tag::new(&tag), (FontBytes::new(Arc::new(bytes)), range));
    }
    if let Some(bytes) = gvar {
        let range = 0..bytes.len();
        found.insert(Tag::new(b"gvar"), (FontBytes::new(bytes), range));
    }
    let table = move |tag| {
        let (data, range) = found.get(&tag)?;
        Some(Blob::Shared(Arc::new(Table(data.clone(), range.clone()))))
    };
    Font::new(TableFunction::new(Arc::new(table)), 0)
}

/// Encode the exact 16.16 multiplier in an intermediate region without
/// changing the 2.14 location the interpreter, CVT and other axes see.
/// For a positive location c the factor is (c - start)/(peak - start).
/// Reflect the region for a negative coordinate. Try each representable
/// width once and accept only exact equality in the loader's arithmetic.
fn exact_region(coord: NormalizedCoord, exact: Fixed) -> Option<[i16; 3]> {
    let c = i32::from(coord.to_bits()).abs();
    let target = exact.abs();
    for width in 2..=16384 {
        let span = Fixed::from_bits(width);
        let offset = (span * target).to_bits();
        let start = c - offset;
        let peak = start + width;
        if start >= 0
            && start < c
            && c < peak
            && peak <= 16384
            && Fixed::ONE.mul_div(Fixed::from_bits(offset), span) == target
        {
            let (peak, start) = (i16::try_from(peak).ok()?, i16::try_from(start).ok()?);
            return Some(if coord < NormalizedCoord::ZERO {
                [-peak, -peak, -start]
            } else {
                [peak, start, peak]
            });
        }
    }
    None
}

/// Keep just the active tuple's original packed point numbers and deltas.
/// Only a face with one active shared peak and no private regions qualifies.
/// The replacement is local to this immutable font location. It never
/// changes the input file or the tables used by shaping and measurement.
fn native_gvar(face: &Face<'_>, axis: usize, exact: Fixed) -> Option<Vec<u8>> {
    use skrifa::raw::tables::variations::PackedPointNumbers;

    const MAX_BYTES: usize = 128 * 1024;
    let table = face.font.gvar().ok()?;
    let count = usize::from(table.glyph_count());
    let shared = usize::from(table.shared_tuple_count());
    let coords = &face.coords;
    if count > 4096
        || shared > 64
        || table.as_bytes().len() > 1024 * 1024
        || coords.len() != usize::from(table.axis_count())
        || coords.len() > 64
    {
        return None;
    }
    let mut factors = vec![Fixed::ZERO; shared];
    if table.compute_scalars(coords, &mut factors) != shared {
        return None;
    }
    let mut active = factors
        .iter()
        .enumerate()
        .filter(|(_, v)| **v != Fixed::ZERO);
    let (selected, factor) = active.next()?;
    let coord = *coords.get(axis)?;
    if active.next().is_some()
        || *factor != coord.to_fixed().abs()
        || table
            .shared_tuples()
            .ok()?
            .tuples()
            .get(selected)
            .ok()?
            .values()
            .get(axis)?
            .get()
            .to_fixed()
            .abs()
            != Fixed::ONE
    {
        return None;
    }
    let mut region = vec![0; 6 * coords.len()];
    for (i, value) in exact_region(coord, exact)?.into_iter().enumerate() {
        let at = 2 * (i * coords.len() + axis);
        region[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }
    // Version 1, long offsets, no shared peaks. Each nonempty record has
    // one embedded peak, an intermediate range and private point numbers.
    let start = 20 + 4 * (count + 1);
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(MAX_BYTES).ok()?;
    bytes.resize(start, 0);
    bytes[1] = 1;
    bytes[4..6].copy_from_slice(&table.axis_count().to_be_bytes());
    bytes[12..14].copy_from_slice(&table.glyph_count().to_be_bytes());
    bytes[15] = 1;
    bytes[16..20].copy_from_slice(&(start as u32).to_be_bytes());
    let mut headers = 32768_usize;
    let mut input = 1024 * 1024_usize;
    for id in 0..count {
        if let Some(raw) = table.data_for_gid(GlyphId::new(id as u32)).ok()? {
            input = input.checked_sub(raw.len())?;
            let flags = raw.read_at::<u16>(0).ok()?;
            let tuples = usize::from(flags & 0x0fff);
            headers = headers.checked_sub(tuples)?;
            let offset = usize::from(raw.read_at::<u16>(2).ok()?);
            if offset < 4 + 4 * tuples || tuples > 64 {
                return None;
            }
            let payload = raw.slice(offset..)?;
            let runs = if flags & 0x8000 != 0 {
                PackedPointNumbers::split_off_front(payload).1
            } else {
                payload
            };
            let points = &payload.as_bytes()[..payload.len().checked_sub(runs.len())?];
            let mut cursor = 0;
            let mut written = false;
            for i in 0..tuples {
                let size = usize::from(raw.read_at::<u16>(4 + i * 4).ok()?);
                let tag = raw.read_at::<u16>(6 + i * 4).ok()?;
                let peak = usize::from(tag & 0x0fff);
                if tag & 0xc000 != 0 || peak >= shared {
                    return None;
                }
                let data = runs.as_bytes().get(cursor..cursor + size)?;
                cursor += size;
                if peak != selected {
                    continue;
                }
                let prefix = if tag & 0x2000 == 0 { points } else { &[] };
                let length = u16::try_from(prefix.len() + data.len()).ok()?;
                if written || bytes.len() + 8 + region.len() + usize::from(length) > MAX_BYTES {
                    return None;
                }
                written = true;
                for field in [1u16, (8 + region.len()) as u16, length, 0xe000] {
                    bytes.extend_from_slice(&field.to_be_bytes());
                }
                bytes.extend_from_slice(&region);
                bytes.extend_from_slice(prefix);
                bytes.extend_from_slice(data);
            }
        }
        let at = 20 + (id + 1) * 4;
        let end = (bytes.len() - start) as u32;
        bytes[at..at + 4].copy_from_slice(&end.to_be_bytes());
    }
    Some(bytes)
}

/// Programs can ask whether both directions are smoothed, and choose heavier
/// horizontal stems. They always run, even if a font wants no grid fitting.
fn smoothing(font: &FontRef<'_>, ppem: f32) -> Vec<u8> {
    let ppem = ppem.round();
    let own = font.gasp().ok().filter(|table| table.version() >= 1);
    let range = own.as_ref().and_then(|table| {
        (table.gasp_ranges().iter()).find(|range| ppem <= f32::from(range.range_max_ppem()))
    });
    let symmetric = range.map_or_else(
        || {
            let maxp = font.maxp().ok();
            ppem > 20. || maxp.and_then(|t| t.max_size_of_instructions()) == Some(0)
        },
        |range| range.range_gasp_behavior().bits() & 8 != 0,
    );
    vec![0, 1, 0, 1, 255, 255, 0, 4 | (u8::from(symmetric) << 3)]
}

/// The origin probe and the painted outlines must run the same size program.
fn interpreter_font(
    face: &Face<'_>,
    ppem: f32,
    mut tables: Vec<([u8; 4], Vec<u8>)>,
    gvar: Option<Arc<Vec<u8>>>,
) -> Option<Font> {
    tables.push((*b"gasp", smoothing(&face.font, ppem)));
    if program(&face.font) == Program::Bytecode
        && let Some(prep) = scaled_cvt_program(face, ppem)
    {
        tables.push((*b"prep", prep));
    }
    replaced(face.input, tables, gvar)
}

/// FreeType scales each control value in whole design units with the full
/// 16.16 factor. Skrifa 0.50 scales 26.6 values with `factor >> 6` instead.
/// One lost unit can change the grid line chosen for a whole stem. WCVTF
/// uses the full factor, so restore only differing entries before `prep`.
fn scaled_cvt_program(face: &Face<'_>, ppem: f32) -> Option<Vec<u8>> {
    // Limit work done in addition to the interpreter. An oversized table
    // stays with the original program, including its normal execution limits.
    const MAX_TABLE_BYTES: usize = 64 * 1024;
    let font = &face.font;
    let scale = factor(font, ppem);
    let cvt = font.cvt().ok()?;
    let prep = font.prep().unwrap_or_default();
    // PUSHW addresses up to 32768 entries. Each correction adds six bytes.
    if cvt.is_empty() || cvt.len() > i16::MAX as usize + 1 || prep.len() > MAX_TABLE_BYTES {
        return None;
    }
    let mut deltas = Vec::<i32>::new();
    if !face.coords.is_empty() && font.cvar().is_ok() {
        deltas.resize(cvt.len(), 0);
        crate::render::tt_hint::cvt_deltas(font, &face.coords, &mut deltas)?;
    } else if scale.trailing_zeros() >= 6 {
        return None;
    }
    let mut program = Vec::new();
    for (index, value) in cvt.iter().enumerate() {
        let delta = deltas.get(index).copied().unwrap_or_default();
        let delta = Fixed::from_bits(delta).to_f26dot6().to_bits();
        let raw = i64::from(value.get()) * 64 + i64::from(delta);
        let units = raw / 64;
        if scale_units(units, scale) != scale_units(raw, scale >> 6) {
            program.push(Opcode::PUSHW001 as u8);
            program.extend(i16::try_from(index).ok()?.to_be_bytes());
            program.extend(i16::try_from(units).ok()?.to_be_bytes());
            program.push(Opcode::WCVTF as u8);
        }
    }
    // Some fonts require hinting and are identified by their table checksums.
    if program.is_empty() || length(font, *b"fpgm") > MAX_TABLE_BYTES || is_hint_reliant(font) {
        return None;
    }
    program.extend_from_slice(prep);
    Some(program)
}

pub(super) fn vertical_units(
    font: &FontRef<'_>,
    gid: GlyphId,
    coords: &[NormalizedCoord],
) -> Option<f32> {
    let delta = font
        .vvar()
        .ok()
        .filter(|_| !coords.is_empty())
        .and_then(|t| t.advance_delta(gid, coords))
        .map_or(0., |d| ((d.to_bits() + 0x8000) >> 16) as f32);
    Some(f32::from(font.vmtx().ok()?.advance(gid)?) + delta)
}

/// Whether the programs of a font ask for ClearType without its compatibility
/// mode. Only then the origins of a glyph are hinted as well. A font with the
/// same programs and one empty shape, whose origin lies between two pixels,
/// shows this by its bearing.
fn hints_origins(face: &Face<'_>, size: f32) -> Option<bool> {
    let table = |tag| Some(face.font.table_data(Tag::new(tag))?.as_bytes().to_vec());
    let units = face.font.head().ok()?.units_per_em();
    let bearing = (f32::from(units) / size / 2.) as i16;
    let mut head = table(b"head")?;
    head.get_mut(50..52)?.fill(0);
    let mut maxp = table(b"maxp")?;
    maxp.get_mut(4..6)?.copy_from_slice(&[0, 1]);
    let mut hhea = table(b"hhea")?;
    hhea.get_mut(34..36)?.copy_from_slice(&[0, 1]);
    let mut hmtx = units.to_be_bytes().to_vec();
    hmtx.extend((-bearing).to_be_bytes());
    // One contour with three points at the origin.
    let mut glyf = vec![0; 18];
    (glyf[1], glyf[11]) = (1, 2);
    glyf[14..17].fill(0x31);
    let tables = vec![
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", vec![0, 0, 0, 9]),
        (*b"maxp", maxp),
    ];
    let font = interpreter_font(face, size, tables, None)?;
    let probe = ScalerFont::hinted(font, size, HintOptions::interpreter());
    let drawn = (probe.outline(GlyphId::new(0))?)
        .draw(DrawMemory::Scratch, &mut Bounds::default())
        .ok()?;
    Some(drawn.x_bearing?.fract() == 0.)
}

/// The glyph whose metrics a glyph uses. The flag tells whether its origins
/// are hinted, which needs a program in a composite glyph.
fn metrics_owner(font: &FontRef<'_>, gid: GlyphId) -> Option<(GlyphId, bool)> {
    let (loca, glyf) = (font.loca(None).ok()?, font.glyf().ok()?);
    let mut owner = gid;
    for _ in 0..8 {
        let Some(Glyph::Composite(glyph)) = loca.get_glyf(owner, &glyf).ok()? else {
            break;
        };
        let mut programmed = false;
        let mut source = None;
        for (component, flags) in glyph.component_glyphs_and_flags() {
            programmed |= flags.contains(CompositeGlyphFlags::WE_HAVE_INSTRUCTIONS);
            if flags.contains(CompositeGlyphFlags::USE_MY_METRICS) {
                source = Some(component);
            }
        }
        match source {
            Some(source) => owner = source,
            None => return Some((owner, programmed)),
        }
    }
    Some((owner, true))
}

/// Scale design units with a 16.16 factor, away from zero at halves.
fn scale_units(units: i64, factor: i64) -> i64 {
    ((units.abs() * factor + 0x8000) >> 16) * units.signum()
}

fn is_cjk_codepoint(ch: u32) -> bool {
    matches!(ch, 0x2E80..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF)
}

/// Checks whether `gid` is mapped from any non-CJK Unicode codepoint by
/// scanning `cmap` Format 12 / Format 4 ranges directly without allocating or
/// iterating CJK ideograph blocks.
fn is_non_cjk_mapped(font: &FontRef<'_>, gid: GlyphId) -> bool {
    use skrifa::raw::tables::cmap::CmapSubtable;
    let target = gid.to_u32();
    let Ok(cmap) = font.cmap() else {
        return false;
    };
    let best = cmap.best_subtable();
    match best.map(|(_, _, sub)| sub) {
        Some(CmapSubtable::Format12(sub)) => {
            for group in sub.groups() {
                let start = group.start_char_code();
                let end = group.end_char_code();
                if (start >= 0x2E80 && end <= 0xD7AF)
                    || (start >= 0xF900 && end <= 0xFAFF)
                    || (start >= 0x20000 && end <= 0x3FFFF)
                {
                    continue;
                }
                let sg = group.start_glyph_id();
                let span = end.saturating_sub(start);
                if target >= sg && target <= sg.saturating_add(span) {
                    let ch = start + (target - sg);
                    if !is_cjk_codepoint(ch) {
                        return true;
                    }
                }
            }
            false
        }
        Some(CmapSubtable::Format4(sub)) => {
            let starts = sub.start_code();
            let ends = sub.end_code();
            let deltas = sub.id_delta();
            let offsets = sub.id_range_offsets();
            let count = starts
                .len()
                .min(ends.len())
                .min(deltas.len())
                .min(offsets.len());
            for i in 0..count {
                let start = u32::from(starts[i].get());
                let end = u32::from(ends[i].get());
                if start == 0xFFFF && end == 0xFFFF {
                    break;
                }
                if (start >= 0x2E80 && end <= 0xD7AF) || (start >= 0xF900 && end <= 0xFAFF) {
                    continue;
                }
                if offsets[i].get() == 0 {
                    let Ok(id) = u16::try_from(target) else {
                        return false;
                    };
                    let ch = u32::from(id.wrapping_sub_signed(deltas[i].get()));
                    if ch >= start && ch <= end && !is_cjk_codepoint(ch) {
                        return true;
                    }
                } else {
                    for ch in start..=end {
                        if !is_cjk_codepoint(ch) && sub.map_codepoint(ch) == Some(gid) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        _ => font
            .charmap()
            .mappings()
            .any(|(ch, g)| g == gid && !is_cjk_codepoint(ch)),
    }
}

/// The highest point of a glyph as its header declares it.
fn header_top(font: &FontRef<'_>, gid: GlyphId) -> Option<i32> {
    let glyph = (font.loca(None).ok()?).get_glyf(gid, &font.glyf().ok()?);
    Some(i32::from(glyph.ok()??.y_max()))
}

/// The hinted origins above and below a glyph in 26.6 pixels. There are none
/// if they stay where the font has them.
fn hinted_origins(font: &FontRef<'_>, gid: GlyphId, factor: i64) -> Option<[i64; 2]> {
    let (owner, true) = metrics_owner(font, gid)? else {
        return None;
    };
    let vmtx = font.vmtx().ok()?;
    let top = i64::from(header_top(font, owner)?) + i64::from(vmtx.side_bearing(owner)?);
    let bottom = top - i64::from(vmtx.advance(owner)?);
    Some([top, bottom].map(|y| (scale_units(y, factor) + 32) & !63))
}

/// The factor from design units to 26.6 pixels.
fn factor(font: &FontRef<'_>, ppem: f32) -> i64 {
    let units = font.head().map_or(1, |head| head.units_per_em().max(1));
    (f64::from(ppem) * 64. * 65536. / f64::from(units)).round() as i64
}

impl FontSet {
    fn pixel_font(&self, index: usize) -> Option<Face<'_>> {
        let input = self.face_input(index).ok()?;
        let font = FontRef::from_index(&input.data, input.collection_index()).ok()?;
        let coords = self.normalized_coords(index).unwrap_or_default();
        let varied = coords.iter().any(|&coord| coord != 0);
        let coords = (coords.iter().copied())
            .filter(|_| varied)
            .map(NormalizedCoord::from_bits)
            .collect();
        Some(Face {
            input,
            font,
            coords,
        })
    }

    /// Grid fitting used to paint a face at one character size.
    pub(crate) fn scaler(&self, index: usize, size: f32) -> Option<Arc<ScalerFont>> {
        let face = self.pixel_font(index)?;
        let mut caches = self.caches.lock().ok()?;
        caches.line_widths.scaler(index, &face, size)
    }

    /// For bytecode faces, whether fpgm or prep uses diagonal vectors.
    /// Glyph programs are checked separately while painting.
    pub(crate) fn bytecode_vectors(&self, index: usize) -> Option<bool> {
        let face = self.pixel_font(index)?;
        if program(&face.font) != Program::Bytecode {
            return None;
        }
        Some(
            self.caches
                .lock()
                .ok()?
                .line_widths
                .diagonal(index, &face.font),
        )
    }

    /// Cached FreeType 2.15.0-precision TrueType interpreter state for one
    /// `(face, size)`, built directly from `FontRef` without constructing a
    /// duplicate `skrifa::ScalerFont`.
    pub(crate) fn tt_instance(
        &self,
        index: usize,
        size: f32,
    ) -> Option<Arc<crate::render::tt_hint::TtInstance>> {
        let face = self.pixel_font(index)?;
        if program(&face.font) != Program::Bytecode {
            return None;
        }
        let mut caches = self.caches.lock().ok()?;
        caches.line_widths.tt_instance(index, &face, size)
    }

    /// Autohinting style of a mapped non-CJK glyph, avoiding `GlyphStyles`
    /// construction and full CJK `cmap` scans when only CJK glyphs are painted.
    pub(crate) fn auto_glyph_style(&self, index: usize, gid: GlyphId) -> Option<GlyphStyle> {
        let face = self.pixel_font(index)?;
        let mut caches = self.caches.lock().ok()?;
        let styles = match caches.line_widths.styles.entry(index) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                if !is_non_cjk_mapped(&face.font, gid) {
                    return None;
                }
                entry.insert(MappedStyles::new(&face.font))
            }
        };
        styles.get(gid, true)
    }

    /// Preserve all interpreter inputs except the unit peak's multiplier.
    /// Cache the compact table once per face, shared by all character sizes.
    pub(crate) fn precise_native_scaler(
        &self,
        index: usize,
        base: &ScalerFont,
        axis: usize,
        exact: Fixed,
    ) -> Option<ScalerFont> {
        let face = self.pixel_font(index)?;
        let table = self
            .caches
            .lock()
            .ok()?
            .line_widths
            .native_gvar
            .entry(index)
            .or_insert_with(|| native_gvar(&face, axis, exact).map(Arc::new))
            .clone()?;
        let ppem = base.ppem()?;
        let font = interpreter_font(&face, ppem, Vec::new(), Some(table))?
            .instance_builder()
            .normalized_coords(face.coords)
            .build();
        Some(ScalerFont::hinted(font, ppem, base.hint_options()?))
    }

    /// The size of outlines painted together with a strike, or else the
    /// character size in 26.6 format.
    pub(crate) fn painted_size(&self, index: usize, size: f32) -> f32 {
        let size = quantized(size);
        let ppem = size.round();
        self.strikes(index)
            .into_iter()
            .flatten()
            .map(|&strike| f32::from(strike))
            .find(|strike| (strike - ppem).abs() < 0.5)
            .unwrap_or(size)
    }

    /// Lowest and highest point of a glyph loaded unhinted at one character
    /// size, in the 26.6 units of the glyph loader. Empty glyphs have none.
    pub(crate) fn unhinted_extent(
        &self,
        index: usize,
        glyph: u32,
        size: f32,
        control: Option<&super::Control<'_>>,
    ) -> Result<Option<[f32; 2]>> {
        let outline = self.outline_at_size(index, glyph, Size::unscaled(), control)?;
        let Some(Face { font, .. }) = self.pixel_font(index) else {
            return Ok(None);
        };
        // A size next to a strike takes the whole size of that strike.
        let ppem = quantized(size);
        let ppem = strike(&font, size).map_or(ppem, |_| ppem.round());
        let factor = factor(&font, ppem);
        let mut extent: Option<[i64; 2]> = None;
        for segment in outline {
            let points = match segment.verb {
                crate::graphics::PathVerb::Move | crate::graphics::PathVerb::Line => 1,
                crate::graphics::PathVerb::Quad => 2,
                crate::graphics::PathVerb::Cubic => 3,
                crate::graphics::PathVerb::Close => 0,
            };
            for point in &segment.points[..points] {
                let y = scale_units(point.y as i64, factor);
                let [low, high] = extent.unwrap_or([y, y]);
                extent = Some([low.min(y), high.max(y)]);
            }
        }
        Ok(extent.map(|extent| extent.map(|v| v as f32 / 64.)))
    }

    /// Ascent and descent of a line at one character size. Both are fitted to
    /// whole pixels at the scale of a strike when the face has one.
    pub(crate) fn line_metrics(&self, index: usize, size: f32) -> Result<(f32, f32)> {
        let m = self.metrics(index)?;
        if (self.faces.get(index)).is_some_and(|face| face.decorations.bitmap_only)
            && let Some(Face { font, .. }) = self.pixel_font(index)
            && let Some(line) = bitmap_line(&font, size)
        {
            return Ok(line);
        }
        let size = self.painted_size(index, size);
        let fit = |em: f32| quantized(em * size).ceil();
        Ok((fit(m.ascent_em), fit(m.descent_em.abs())))
    }

    /// Sizes of embedded bitmaps, or None if glyph metrics do not follow
    /// the outline or an embedded strike of the face.
    fn strikes(&self, index: usize) -> Option<&[u8]> {
        self.faces.get(index)?.strikes.as_deref()
    }

    fn fits_pixels(&self, index: usize) -> bool {
        self.strikes(index).is_some()
    }

    /// The face directory already records all square, nonzero EBLC strikes.
    pub(crate) fn has_bitmap_strikes(&self, index: usize) -> bool {
        self.strikes(index).is_some_and(|sizes| !sizes.is_empty())
    }

    pub(crate) fn embedded_bitmap(&self, index: usize, glyph: u32, size: f32) -> Option<Embedded> {
        if !self.has_bitmap_strikes(index) {
            return None;
        }
        let font = self.pixel_font(index)?.font;
        embedded(&font, &strike(&font, size)?, GlyphId::new(glyph))
    }

    /// Replace the nominal advances of a horizontal run with the advances of
    /// the painted glyphs, including synthetic weight, and keep attached
    /// marks at their unrounded anchors relative to the fitted pen.
    pub(crate) fn fit_painted_advances(
        &self,
        index: usize,
        size: f32,
        bold: bool,
        adjust_marks: bool,
        glyphs: &mut [ShapedGlyph],
    ) -> Result<()> {
        if !size.is_finite() || size <= 0. || size > 4096. {
            return Err(Error::argument("Invalid shaping font size"));
        }
        if !self.fits_pixels(index) {
            return Ok(());
        }
        let Some(face) = self.pixel_font(index) else {
            return Ok(());
        };
        let (font, coords) = (&face.font, &face.coords);
        let Some(count) = font.hhea().ok().map(|t| t.number_of_h_metrics()) else {
            return Ok(());
        };
        let (Some(hmtx), Some(last)) = (
            font.table_data(Tag::new(b"hmtx")),
            count.checked_sub(1).map(u32::from),
        ) else {
            return Ok(());
        };
        let design = font.glyph_metrics(Size::unscaled(), LocationRef::new(coords));
        let scale = size / self.metrics(index)?.units_per_em.max(1.);
        let mut painted = Painted::new(self, index, size, bold, &face);
        let mut pen = 0.;
        let mut base = None;
        for g in glyphs {
            if g.flags & GLYPH_HIDDEN != 0 {
                continue;
            }
            if g.advance_x <= 0. {
                if adjust_marks
                    && g.offset_x != 0.
                    && let Some((start, origin, advance)) = base
                    && start == g.start
                {
                    g.offset_x = (g.offset_x + advance) + origin - pen;
                }
                continue;
            }
            base = Some((g.start, pen, g.advance_x));
            let units = if coords.is_empty() {
                read_be_u16(hmtx.as_bytes(), g.glyph.min(last) as usize * 4).map(f32::from)
            } else {
                design.advance_width(GlyphId::new(g.glyph)).map(f32::round)
            };
            if let Some(units) = units {
                // Adjustments are whole design units, scaled on their own.
                let delta = (g.advance_x / scale).round() - units;
                g.advance_x = painted.advance(g.glyph, units) + delta * scale;
            }
            pen += g.advance_x;
        }
        Ok(())
    }

    /// Advance along a vertical column, before positioning adjustments.
    /// Faces without vertical metrics advance by the character size.
    pub(super) fn painted_height(
        &self,
        index: usize,
        glyph: u32,
        size: f32,
        bold: bool,
    ) -> Option<f32> {
        if !self.fits_pixels(index) {
            return None;
        }
        let face = self.pixel_font(index)?;
        let (font, coords) = (&face.font, &face.coords);
        let vertical = font.vhea().is_ok() && font.vmtx().is_ok();
        if !vertical {
            return Some(quantized(size));
        }
        let gid = GlyphId::new(glyph);
        let ppem = scaled_size(font, size);
        let scale = ppem / self.metrics(index).ok()?.units_per_em.max(1.);
        if let Some(image) = strike(font, size).and_then(|s| embedded(font, &s, gid)) {
            // Small bitmap metrics have no vertical advance of their own.
            let advance = match image.vertical[2] {
                0 => quantized(vertical_units(font, gid, coords)? * scale).round(),
                advance => advance as f32,
            };
            let weight = if bold && advance != 0. {
                embolden_strength(size).floor()
            } else {
                0.
            };
            return Some(advance + weight);
        }
        let moved = coords.is_empty()
            && (self.caches.lock().ok()?.line_widths).moves_origins(index, &face, size);
        let origins = moved
            .then(|| hinted_origins(font, gid, factor(font, ppem)))
            .flatten();
        let advance = if let Some([top, bottom]) = origins {
            (top - bottom) as f32 / 64.
        } else if program(font) == Program::Automatic {
            let own = factor(font, ppem);
            let mut caches = self.caches.lock().ok()?;
            let own = (caches.line_widths).stretched(index, &face, gid, ppem, own);
            let units = vertical_units(font, gid, coords)?.round() as i64;
            ((scale_units(units, own) + 32) >> 6) as f32
        } else {
            let owner = metrics_owner(font, gid).map_or(gid, |owner| owner.0);
            quantized(vertical_units(font, owner, coords)? * scale).round()
        };
        Some(if bold && advance != 0. {
            advance + embolden_strength(size)
        } else {
            advance
        })
    }

    /// Metrics of an upright glyph from its vertical and horizontal bearings.
    pub(crate) fn column_glyph(&self, index: usize, glyph: u32, size: f32) -> Option<ColumnGlyph> {
        if !self.fits_pixels(index) {
            let Face { font, coords, .. } = self.pixel_font(index)?;
            let gid = GlyphId::new(glyph);
            let units = font
                .vhea()
                .ok()
                .and_then(|_| vertical_units(&font, gid, &coords));
            let upem = self.metrics(index).ok()?.units_per_em.max(1.);
            let height = units.map_or(size, |units| units * size / upem);
            return Some(ColumnGlyph {
                origin: color_origin(&font, gid, size, height)?,
                // No blank space is taken from images.
                ink: [0., f32::INFINITY],
            });
        }
        let key = (index, size.to_bits(), glyph);
        let mut caches = self.caches.lock().ok()?;
        let cache = &mut caches.line_widths;
        if let Some(metrics) = cache.columns.get(&key) {
            return *metrics;
        }
        let metrics = self.measure_column(cache, index, glyph, size);
        if cache.columns.len() >= MAX_SHAPE_CACHE_ENTRIES {
            cache.columns.clear();
        }
        cache.columns.insert(key, metrics);
        metrics
    }

    fn measure_column(
        &self,
        cache: &mut Widths,
        index: usize,
        glyph: u32,
        size: f32,
    ) -> Option<ColumnGlyph> {
        let face = self.pixel_font(index)?;
        let (font, coords) = (&face.font, &face.coords);
        let gid = GlyphId::new(glyph);
        if let Some(image) = strike(font, size).and_then(|s| embedded(font, &s, gid)) {
            let [x, y, _] = image.vertical;
            return Some(ColumnGlyph {
                origin: [(x - image.left) as f32, -(y + image.top) as f32],
                ink: [y as f32, y as f32 + image.height as f32],
            });
        }
        let kind = program(font);
        let ppem = scaled_size(font, size);
        let glyphs = font.outline_glyphs();
        let outline = glyphs.get(gid)?;
        let moved = coords.is_empty() && cache.moves_origins(index, &face, size);
        let mut bounds = Bounds::default();
        let drawn = cache.scaler(index, &face, size).and_then(|scaler| {
            let outline = scaler.outline(gid)?;
            outline.draw(DrawMemory::Scratch, &mut bounds).ok()
        });
        if drawn.is_none() {
            bounds = Bounds::default();
            let settings = DrawSettings::unhinted(Size::new(ppem), LocationRef::new(coords));
            outline.draw(settings, &mut Pen(&mut bounds)).ok()?;
        }
        // All further metrics are 26.6 integers, as in the glyph loader.
        let fixed = |v: f32| (v * 64.).round() as i32;
        let (mut left, bottom, mut top) = (
            fixed(bounds.min[0]),
            fixed(bounds.min[1]),
            fixed(bounds.max[1]),
        );
        // The loader converts with a 16.16 scale in both directions.
        let factor = factor(font, ppem);
        let scale = |units: i32| scale_units(i64::from(units), factor) as i32;
        let units = |v: i32| {
            let half = factor / 2;
            let whole = ((i64::from(v.abs()) << 16) + half) / factor;
            i32::from((whole * i64::from(v.signum())) as i16)
        };
        let (owner, programmed) = metrics_owner(font, gid).unwrap_or((gid, false));
        let width = font
            .glyph_metrics(Size::unscaled(), LocationRef::new(coords))
            .advance_width(owner)
            .map_or(0, |w| w.round() as i32);
        let mut design = Bounds::default();
        glyphs
            .get(gid)?
            .draw(
                DrawSettings::unhinted(Size::unscaled(), LocationRef::new(coords)),
                &mut Pen(&mut design),
            )
            .ok()?;
        let high = design.max[1].round() as i32;
        let extent = high - design.min[1].round() as i32;
        let bearing = font
            .vhea()
            .and_then(|_| font.vmtx())
            .ok()
            .and_then(|t| t.side_bearing(owner))
            .map(i32::from);
        // The origin lies above the declared box, however far the ink reaches.
        // A composite glyph can use that of a component.
        let declared = (coords.is_empty()).then(|| header_top(font, owner));
        let bearing = bearing.map(|b| b + declared.flatten().unwrap_or(high) - high);
        let line = || {
            font.os2()
                .map(|t| i32::from(t.s_typo_ascender()) - i32::from(t.s_typo_descender()))
                .or_else(|_| {
                    font.hhea().map(|t| {
                        i32::from(t.ascender().to_i16()) - i32::from(t.descender().to_i16())
                    })
                })
                .unwrap_or_default()
        };
        let floor = |v: i32| v.div_euclid(64) * 64;
        let ceil = |v: i32| (v + 63).div_euclid(64) * 64;
        let (x, y) = match kind {
            Program::Automatic => {
                // The fitted box is rounded outwards before the unhinted
                // vector between both origins is applied.
                left = floor(left);
                top = ceil(top);
                let above = bearing.unwrap_or_else(|| (line() - extent) / 2);
                let stretched = cache.stretched(index, &face, gid, ppem, factor);
                (
                    floor(left + scale(-(width / 2))),
                    floor(top + scale_units(i64::from(above - high), stretched) as i32),
                )
            }
            Program::Bytecode => {
                let origins = moved.then(|| hinted_origins(font, gid, factor)).flatten();
                let above = bearing.map_or_else(
                    || (line() - units(top - bottom)) / 2,
                    |b| units(origins.map_or(scale(high + b), |[y, _]| y as i32) - top),
                );
                let hinted = drawn
                    .filter(|_| moved && programmed)
                    .and_then(|metrics| metrics.h_advance);
                let width = hinted.map_or_else(|| scale(width), fixed);
                (left - width / 2, scale(above))
            }
            Program::Postscript => {
                let above = bearing.map_or_else(
                    || {
                        // Only the depth below the baseline counts, unless the
                        // whole glyph is there.
                        let mut height = top - bottom;
                        if top > 0 {
                            height -= top;
                        } else if height < top {
                            height = top;
                        }
                        let line = match scale(line()) {
                            0 => height * 12 / 10,
                            line => line,
                        };
                        (line - height) / 2
                    },
                    scale,
                );
                (left - scale(width) / 2, above)
            }
        };
        let pixels = |v: i32| v as f32 / 64.;
        let (above, end) = (floor(y), ceil(y + top - bottom));
        Some(ColumnGlyph {
            origin: [pixels(floor(x) - floor(left)), pixels(-(above + ceil(top)))],
            ink: [pixels(above), pixels(end)],
        })
    }
}

/// Lazily prepared scaler for the advances of one run.
struct Painted<'a> {
    fonts: &'a FontSet,
    face: &'a Face<'a>,
    strike: Option<BitmapSize>,
    kind: Program,
    index: usize,
    size: f32,
    ppem: f32,
    upem: f32,
    bold: bool,
    /// Whether the scaler decides about the advances.
    fitted: bool,
}

impl<'a> Painted<'a> {
    fn new(fonts: &'a FontSet, index: usize, size: f32, bold: bool, face: &'a Face<'a>) -> Self {
        let font = &face.font;
        let kind = program(font);
        let fitted = kind == Program::Automatic
            || fonts
                .caches
                .lock()
                .is_ok_and(|mut caches| caches.line_widths.moves_origins(index, face, size));
        Self {
            fonts,
            face,
            strike: strike(font, size),
            kind,
            index,
            size,
            ppem: scaled_size(font, size),
            upem: font
                .head()
                .map_or(1., |h| f32::from(h.units_per_em().max(1))),
            bold,
            fitted,
        }
    }

    fn advance(&mut self, gid: u32, units: f32) -> f32 {
        let key = (self.index, self.size.to_bits(), gid, self.bold);
        let fonts = self.fonts;
        let mut caches = fonts.caches.lock().ok();
        if let Some(width) = caches
            .as_ref()
            .and_then(|c| c.line_widths.advances.get(&key))
        {
            return *width;
        }
        let glyph = GlyphId::new(gid);
        let image = self
            .strike
            .as_ref()
            .and_then(|s| embedded(&self.face.font, s, glyph));
        let mut width = if let Some(image) = &image {
            image.advance
        } else {
            let fitted = self
                .fitted
                .then(|| self.fit(caches.as_deref_mut().map(|c| &mut c.line_widths), glyph))
                .flatten();
            fitted.unwrap_or_else(|| {
                let units = self.shared_units(glyph).unwrap_or(units);
                (self.phantom_advance(glyph, units))
                    .unwrap_or_else(|| quantized(units * self.ppem / self.upem).round())
            })
        };
        if self.bold && width > 0. {
            // Bitmaps grow by whole pixels, and blank ones not at all.
            width += match &image {
                Some(image) if image.data.is_empty() => 0.,
                Some(_) => embolden_strength(self.size).floor().max(1.),
                None => embolden_strength(self.size),
            };
        }
        if let Some(caches) = caches.as_deref_mut() {
            let widths = &mut caches.line_widths.advances;
            if widths.len() >= MAX_SHAPE_CACHE_ENTRIES {
                widths.clear();
            }
            widths.insert(key, width);
        }
        width
    }

    fn fit(&self, cache: Option<&mut Widths>, glyph: GlyphId) -> Option<f32> {
        let mut local = Widths::default();
        let widths = cache.unwrap_or(&mut local);
        if self.kind == Program::Bytecode
            && widths.diagonal(self.index, &self.face.font)
            && let Some(inst) = widths.tt_instance(self.index, self.face, self.size)
            && let Some(advance) = crate::render::tt_hint::TtRunner::default()
                .hinted_advance(&inst, &self.face.font, &self.face.coords, glyph)
                .filter(|v| v.is_finite() && *v >= 0.)
        {
            return Some(advance);
        }
        let scaler = widths.scaler(self.index, self.face, self.size)?;
        if self.kind == Program::Automatic && scaler.font().is_hint_reliant() {
            return None;
        }
        (scaler.outline(glyph)?)
            .draw(DrawMemory::Scratch, &mut Bounds::default())
            .ok()?
            .h_advance
            .filter(|v| v.is_finite() && *v >= 0.)
    }

    /// TrueType scales the two ends of an advance on their own, starting at
    /// `xMin - lsb`, and rounds their difference to a pixel.
    fn phantom_advance(&self, glyph: GlyphId, units: f32) -> Option<f32> {
        if self.kind != Program::Bytecode || !self.face.coords.is_empty() {
            return None;
        }
        let font = &self.face.font;
        let owner = metrics_owner(font, glyph).map_or(glyph, |owner| owner.0);
        let header = font.loca(None).ok()?.get_glyf(owner, &font.glyf().ok()?);
        let x_min = header.ok()?.map_or(0, |g| g.x_min());
        let start = i64::from(x_min) - i64::from(font.hmtx().ok()?.side_bearing(owner)?);
        let upem = self.upem as i64;
        let factor = ((((self.ppem * 64.).round() as i64) << 16) + upem / 2) / upem;
        let advance = scale_units(start + units as i64, factor) - scale_units(start, factor);
        Some(((advance + 32) >> 6) as f32)
    }

    /// The advance of a component, if a glyph takes its metrics.
    fn shared_units(&self, glyph: GlyphId) -> Option<f32> {
        let font = &self.face.font;
        let owner = metrics_owner(font, glyph)?.0;
        (owner != glyph).then_some(())?;
        let location = LocationRef::new(&self.face.coords);
        let metrics = font.glyph_metrics(Size::unscaled(), location);
        metrics.advance_width(owner).map(f32::round)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Face, FaceInput, Fixed, FontRef, GlyphId, NormalizedCoord, TableProvider, exact_region,
        native_gvar, scaled_cvt_program,
    };

    #[test]
    fn native_regions_preserve_shared_and_private_point_deltas() {
        use skrifa::raw::{FontRead, tables::gvar::Gvar};
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/fonts/variable.ttf"),
        )
        .unwrap();
        let input = FaceInput::owned(&super::super::FontInput::from_vec(bytes, 0));
        for (axis, sign) in [(0, 1), (0, -1), (1, 1), (1, -1)] {
            let exact = Fixed::from_bits(sign * 29491);
            let mut coords = vec![NormalizedCoord::ZERO; 2];
            coords[axis] = exact.to_f2dot14();
            let face = Face {
                input: &input,
                font: FontRef::new(&input.data).unwrap(),
                coords,
            };
            let original = face.font.gvar().unwrap();
            let bytes = native_gvar(&face, axis, exact).unwrap();
            let encoded = Gvar::read(bytes.as_slice().into()).unwrap();
            let mut checked = 0;
            for gid in 0..original.glyph_count() {
                let id = GlyphId::from(gid);
                let Some(data) = original.glyph_variation_data(id).unwrap() else {
                    continue;
                };
                let Some((old, _)) = data.active_tuples_at(&face.coords).next() else {
                    continue;
                };
                let new = encoded.glyph_variation_data(id).unwrap().unwrap();
                let (tuple, scalar) = new.active_tuples_at(&face.coords).next().unwrap();
                assert_eq!(scalar, exact.abs());
                assert!(old.deltas().eq(tuple.deltas()));
                checked += 1;
            }
            assert!(checked > 0);
        }
        // No interval of width up to one em represents this ratio.
        assert!(exact_region(NormalizedCoord::from_bits(8192), Fixed::from_bits(32767)).is_none());
    }

    /// A single axis adds +1 and -1 to control values +100 and -100.
    fn size_program(coord: f32, prep: &[u8]) -> Option<Vec<u8>> {
        let mut head = [0; 54];
        head[18..20].copy_from_slice(&1024_u16.to_be_bytes());
        let tables: [(&[u8; 4], &[u8]); 5] = [
            (
                b"cvar",
                &[0, 1, 0, 0, 0, 1, 0, 14, 0, 3, 0x80, 0, 0x40, 0, 1, 1, 255],
            ),
            (b"cvt ", &[0, 100, 255, 156]),
            (b"fvar", &[0, 1, 0, 0, 0, 16, 0, 2, 0, 1, 0, 20, 0, 0, 0, 8]),
            (b"head", &head),
            (b"prep", prep),
        ];
        let mut data = vec![0; 12 + 16 * tables.len()];
        data[..6].copy_from_slice(&[0, 1, 0, 0, 0, 5]);
        for (index, (tag, table)) in tables.into_iter().enumerate() {
            let offset = data.len() as u32;
            let start = 12 + 16 * index;
            data[start..start + 4].copy_from_slice(tag);
            data[start + 8..start + 12].copy_from_slice(&offset.to_be_bytes());
            data[start + 12..start + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
            data.extend_from_slice(table);
        }
        let input = FaceInput::owned(&super::super::FontInput::from_vec(data, 0));
        let face = Face {
            input: &input,
            font: FontRef::new(&input.data).unwrap(),
            coords: vec![NormalizedCoord::from_f32(coord)],
        };
        scaled_cvt_program(&face, 16.)
    }

    #[test]
    fn control_variations_truncate_before_scaling() {
        // At this scale one design unit is exactly 1/64 px. Only the
        // intermediate instance needs adjustment. Preserve the original prep.
        assert_eq!(size_program(0., &[1]), None);
        assert_eq!(size_program(1., &[1]), None);
        assert_eq!(
            size_program(0.5, &[1]).unwrap(),
            [0xb9, 0, 0, 0, 100, 0x70, 0xb9, 0, 1, 255, 156, 0x70, 1]
        );
        assert_eq!(size_program(0.5, &vec![0; 65_537]), None);
    }
}
