// SPDX-License-Identifier: MIT
//! Metrics of a glyph as it is loaded for painting at one character size:
//! an embedded bitmap when the face has a strike for the size, otherwise the
//! grid-fitted outline. Positioning deltas keep their unrounded scale.
use super::{
    FontSet, GLYPH_HIDDEN, MAX_SHAPE_CACHE_ENTRIES, Result, ShapedGlyph, embolden_strength,
    read_be_u16,
};
use exreader_core::error::Error;
use skrifa::{
    FontRef, GlyphId, MetadataProvider, Tag,
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{
        DrawSettings, Engine, HintingInstance, HintingOptions, OutlineGlyphCollection, OutlinePen,
        SmoothMode, Target,
    },
    raw::{
        TableProvider,
        tables::bitmap::{
            BitmapContent, BitmapDataFormat, BitmapLocation, BitmapMetrics, BitmapSize,
            IndexSubtable,
        },
        tables::glyf::{CompositeGlyphFlags, Glyph},
        types::GlyphId16,
    },
};
use std::{collections::HashMap, sync::Arc};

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

struct Scaler {
    key: (usize, u32),
    hint: Option<HintingInstance>,
}

// Faces (including their collection index and variation instance) are
// immutable for the lifetime of this font set. Keep just one active scaler.
#[derive(Default)]
pub(super) struct Widths {
    scaler: Option<Scaler>,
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

impl Widths {
    fn hints(
        &mut self,
        key: (usize, u32),
        create: impl FnOnce() -> Option<HintingInstance>,
    ) -> Option<&HintingInstance> {
        if self.scaler.as_ref().is_none_or(|s| s.key != key) {
            self.scaler = Some(Scaler {
                key,
                hint: create(),
            });
        }
        self.scaler.as_ref()?.hint.as_ref()
    }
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
impl OutlinePen for Bounds {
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

fn length(font: &FontRef<'_>, tag: [u8; 4]) -> usize {
    font.table_data(Tag::new(&tag))
        .map_or(0, |t| t.as_bytes().len())
}

/// Character sizes first enter the scaler in 26.6 format.
fn quantized(size: f32) -> f32 {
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

/// Character sizes with embedded bitmaps, or None for color strikes,
/// which are scaled to any size.
pub(super) fn strike_sizes(font: &FontRef<'_>) -> Option<Arc<[u8]>> {
    if length(font, *b"CBLC") != 0 || length(font, *b"sbix") != 0 {
        return None;
    }
    Some(font.eblc().map_or_else(
        |_| Arc::default(),
        |table| {
            let sizes = table.bitmap_sizes().iter();
            sizes
                .filter(|s| square(s))
                .map(BitmapSize::ppem_y)
                .collect()
        },
    ))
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

/// Ascent and descent of a face without outlines, at the smallest strike which
/// covers the size or else the largest one.
fn bitmap_line(font: &FontRef<'_>, size: f32) -> Option<(f32, f32)> {
    let sizes = font.cblc().ok()?.bitmap_sizes();
    let ppem = |s: &BitmapSize| f32::from(s.ppem_y());
    let used = || sizes.iter().filter(|s| s.ppem_y() > 0);
    let strike = (used().filter(|s| ppem(s) >= size))
        .min_by_key(|s| s.ppem_y())
        .or_else(|| used().max_by_key(|s| s.ppem_y()))?;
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
    let scale = size / ppem(strike);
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

fn locate(font: &FontRef<'_>, strike: &BitmapSize, gid: GlyphId) -> Option<BitmapLocation> {
    let table = font.eblc().ok()?.offset_data();
    let mut location = strike.location(table, gid).ok()?;
    let list = strike.index_subtable_list(table).ok()?;
    let record = list.index_subtable_records().iter().find(|r| {
        (r.first_glyph_index()..=r.last_glyph_index())
            .contains(&GlyphId16::new(gid.to_u32() as u16))
    })?;
    // The table reader leaves the offsets of a sparse index relative to
    // the images of its subtable.
    if let IndexSubtable::Format4(sparse) = record.index_subtable(list.offset_data()).ok()? {
        location.data_offset += sparse.image_data_offset() as usize;
    }
    Some(location)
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
    let location = locate(font, strike, gid).filter(|at| !at.is_empty())?;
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

/// Whether the font asks for symmetric smoothing at a pixel size. Programs
/// can query this and choose heavier horizontal stems.
fn symmetric(font: &FontRef<'_>, ppem: f32) -> bool {
    font.gasp().map_or(true, |table| {
        table
            .gasp_ranges()
            .iter()
            .find(|range| ppem <= f32::from(range.range_max_ppem()))
            .is_none_or(|range| range.range_gasp_behavior().bits() & 8 != 0)
    })
}

fn instance(
    font: &FontRef<'_>,
    glyphs: &OutlineGlyphCollection<'_>,
    size: f32,
    coords: &[NormalizedCoord],
    automatic: bool,
) -> Option<HintingInstance> {
    let options = HintingOptions {
        engine: if automatic {
            Engine::Auto(None)
        } else {
            Engine::Interpreter
        },
        target: Target::Smooth {
            mode: SmoothMode::Normal,
            symmetric_rendering: symmetric(font, size),
            // Programs move points vertically only, even in a glyph which
            // requests otherwise. Advances stay linear.
            preserve_linear_metrics: !automatic,
        },
    };
    HintingInstance::new(glyphs, Size::new(size), LocationRef::new(coords), options).ok()
}

/// Grid fitting used to paint a face at one character size.
pub(crate) fn painted_hints(
    font: &FontRef<'_>,
    size: f32,
    coords: &[NormalizedCoord],
) -> Option<HintingInstance> {
    let glyphs = font.outline_glyphs();
    let automatic = program(font) == Program::Automatic && !glyphs.require_interpreter();
    instance(font, &glyphs, scaled_size(font, size), coords, automatic)
}

/// The origin which the shaper subtracts from vertical glyph positions,
/// in design units. SDK offsets contain positioning only.
pub(super) fn shaper_origin(
    font: &FontRef<'_>,
    gid: GlyphId,
    coords: &[NormalizedCoord],
) -> [f32; 2] {
    let half = font
        .glyph_metrics(Size::unscaled(), LocationRef::new(coords))
        .advance_width(gid)
        .map_or(0., |w| (w / 2.).trunc());
    let line = font
        .os2()
        .map(|t| {
            (
                i32::from(t.s_typo_ascender()),
                i32::from(t.s_typo_descender()),
            )
        })
        .or_else(|_| {
            font.hhea().map(|t| {
                (
                    i32::from(t.ascender().to_i16()),
                    i32::from(t.descender().to_i16()),
                )
            })
        })
        .unwrap_or_default();
    let vertical = if let Ok(vorg) = font.vorg() {
        i32::from(vorg.vertical_origin_y(gid))
    } else if coords.is_empty()
        && let Ok(loca) = font.loca(None)
        && let Ok(glyf) = font.glyf()
        && let Ok(glyph) = loca.get_glyf(gid, &glyf)
    {
        let (low, high) = glyph.map_or((0, 0), |g| (i32::from(g.y_min()), i32::from(g.y_max())));
        font.vmtx()
            .ok()
            .and_then(|t| t.side_bearing(gid))
            .map_or_else(
                || high + ((line.0 - line.1 - (high - low)) >> 1),
                |bearing| high + i32::from(bearing),
            )
    } else {
        line.0
    };
    [half, vertical as f32]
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
        .and_then(|t| t.advance_height_delta(gid, coords).ok())
        .map_or(0., |d| d.to_i32() as f32);
    Some(f32::from(font.vmtx().ok()?.advance(gid)?) + delta)
}

/// Whether the programs of a font ask for ClearType without its compatibility
/// mode. Only then the origins of a glyph are hinted as well. A font with the
/// same programs and one empty shape, whose origin lies between two pixels,
/// shows this by its bearing.
fn hints_origins(font: &FontRef<'_>, size: f32) -> Option<bool> {
    let table = |tag| Some(font.table_data(Tag::new(tag))?.as_bytes().to_vec());
    let units = font.head().ok()?.units_per_em();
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
    let tables = [
        (b"cvt ", table(b"cvt ").unwrap_or_default()),
        (b"fpgm", table(b"fpgm").unwrap_or_default()),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", vec![0, 0, 0, 9]),
        (b"maxp", maxp),
        (b"prep", table(b"prep").unwrap_or_default()),
    ];
    let mut data = vec![0, 1, 0, 0, 0, tables.len() as u8, 0, 0, 0, 0, 0, 0];
    let mut at = data.len() + 16 * tables.len();
    for (tag, bytes) in &tables {
        data.extend_from_slice(*tag);
        for value in [0, at, bytes.len()] {
            data.extend((value as u32).to_be_bytes());
        }
        at += bytes.len();
    }
    data.extend(tables.iter().flat_map(|(_, bytes)| bytes));

    let probe = FontRef::new(&data).ok()?;
    let glyphs = probe.outline_glyphs();
    let options = HintingOptions {
        engine: Engine::Interpreter,
        target: Target::Smooth {
            mode: SmoothMode::Normal,
            symmetric_rendering: symmetric(font, size),
            preserve_linear_metrics: false,
        },
    };
    let hint =
        HintingInstance::new(&glyphs, Size::new(size), LocationRef::default(), options).ok()?;
    let settings = DrawSettings::hinted(&hint, false);
    let drawn = glyphs
        .get(GlyphId::new(0))?
        .draw(settings, &mut Bounds::default());
    Some(drawn.ok()?.lsb?.fract() == 0.)
}

/// The height of a glyph whose origins above and below the outline are each
/// rounded to a pixel. Composite glyphs without a program
/// only round their height, unless they take the metrics of a component.
fn programmed_height(font: &FontRef<'_>, mut gid: GlyphId, size: f32) -> Option<f32> {
    let (loca, glyf) = (font.loca(None).ok()?, font.glyf().ok()?);
    let mut glyph = loca.get_glyf(gid, &glyf).ok()??;
    for _ in 0..8 {
        let Glyph::Composite(composite) = &glyph else {
            break;
        };
        let mut programmed = false;
        let mut source = None;
        for (component, flags) in composite.component_glyphs_and_flags() {
            programmed |= flags.contains(CompositeGlyphFlags::WE_HAVE_INSTRUCTIONS);
            if flags.contains(CompositeGlyphFlags::USE_MY_METRICS) {
                source = Some(component);
            }
        }
        let Some(source) = source else {
            if programmed {
                break;
            }
            return None;
        };
        gid = source.into();
        glyph = loca.get_glyf(gid, &glyf).ok()??;
    }
    let vmtx = font.vmtx().ok()?;
    let units = i64::from(font.head().ok()?.units_per_em().max(1));
    let scale = (((size * 64.).round() as i64) << 16) / units;
    let pixels = |y: i64| {
        let scaled = ((y.abs() * scale + 0x8000) >> 16) * y.signum();
        ((scaled + 32) >> 6) as f32
    };
    let top = i64::from(glyph.y_max()) + i64::from(vmtx.side_bearing(gid)?);
    Some(pixels(top) - pixels(top - i64::from(vmtx.advance(gid)?)))
}

impl FontSet {
    fn pixel_font(&self, index: usize) -> Option<(FontRef<'_>, Vec<NormalizedCoord>)> {
        let source = self.source(index).ok()?;
        let font = FontRef::from_index(&source.data, source.collection_index()).ok()?;
        let coords = self
            .normalized_coords(index)
            .unwrap_or_default()
            .iter()
            .copied()
            .map(NormalizedCoord::from_bits)
            .collect();
        Some((font, coords))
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

    /// Ascent and descent of a line at one character size. Both are fitted to
    /// whole pixels at the scale of a strike when the face has one.
    pub(crate) fn line_metrics(&self, index: usize, size: f32) -> Result<(f32, f32)> {
        let m = self.metrics(index)?;
        if (self.faces.get(index)).is_some_and(|face| face.decorations.bitmap_only)
            && let Some((font, _)) = self.pixel_font(index)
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

    pub(crate) fn embedded_bitmap(&self, index: usize, glyph: u32, size: f32) -> Option<Embedded> {
        if !self.fits_pixels(index) {
            return None;
        }
        let (font, _) = self.pixel_font(index)?;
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
        let Some((font, coords)) = self.pixel_font(index) else {
            return Ok(());
        };
        let Some(count) = font.hhea().ok().map(|t| t.number_of_h_metrics()) else {
            return Ok(());
        };
        let (Some(hmtx), Some(last)) = (
            font.table_data(Tag::new(b"hmtx")),
            count.checked_sub(1).map(u32::from),
        ) else {
            return Ok(());
        };
        let design = font.glyph_metrics(Size::unscaled(), LocationRef::new(&coords));
        let scale = size / self.metrics(index)?.units_per_em.max(1.);
        let mut painted = Painted::new(self, index, size, bold, &font, &coords);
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

    fn moves_origins(&self, index: usize, font: &FontRef<'_>, size: f32) -> bool {
        if program(font) != Program::Bytecode {
            return false;
        }
        let key = (index, size.to_bits());
        let Ok(mut caches) = self.caches.lock() else {
            return false;
        };
        let origins = &mut caches.line_widths.origins;
        if let Some(&moves) = origins.get(&key) {
            return moves;
        }
        if origins.len() >= MAX_SHAPE_CACHE_ENTRIES {
            origins.clear();
        }
        let moves = hints_origins(font, size).unwrap_or(false);
        origins.insert(key, moves);
        moves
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
        let (font, coords) = self.pixel_font(index)?;
        let vertical = font.vhea().is_ok() && font.vmtx().is_ok();
        if !vertical {
            return Some(quantized(size));
        }
        let gid = GlyphId::new(glyph);
        let scale = scaled_size(&font, size) / self.metrics(index).ok()?.units_per_em.max(1.);
        if let Some(image) = strike(&font, size).and_then(|s| embedded(&font, &s, gid)) {
            // Small bitmap metrics have no vertical advance of their own.
            let advance = match image.vertical[2] {
                0 => quantized(vertical_units(&font, gid, &coords)? * scale).round(),
                advance => advance as f32,
            };
            let weight = if bold && advance != 0. {
                embolden_strength(size).floor()
            } else {
                0.
            };
            return Some(advance + weight);
        }
        let ppem = scaled_size(&font, size);
        let programmed = coords.is_empty() && self.moves_origins(index, &font, ppem);
        let advance = programmed
            .then(|| programmed_height(&font, gid, ppem))
            .flatten();
        let advance = match advance {
            Some(advance) => advance,
            None => quantized(vertical_units(&font, gid, &coords)? * scale).round(),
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
            return None;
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
        let (font, coords) = self.pixel_font(index)?;
        let gid = GlyphId::new(glyph);
        if let Some(image) = strike(&font, size).and_then(|s| embedded(&font, &s, gid)) {
            let [x, y, _] = image.vertical;
            return Some(ColumnGlyph {
                origin: [(x - image.left) as f32, -(y + image.top) as f32],
                ink: [y as f32, y as f32 + image.height as f32],
            });
        }
        let kind = program(&font);
        let ppem = scaled_size(&font, size);
        let glyphs = font.outline_glyphs();
        let outline = glyphs.get(gid)?;
        let mut bounds = Bounds::default();
        let hint = cache.hints((index, size.to_bits()), || {
            instance(&font, &glyphs, ppem, &coords, kind == Program::Automatic)
        });
        let hinted = hint.is_some_and(|hint| {
            outline
                .draw(DrawSettings::hinted(hint, false), &mut bounds)
                .is_ok()
        });
        if !hinted {
            bounds = Bounds::default();
            let settings = DrawSettings::unhinted(Size::new(ppem), LocationRef::new(&coords));
            outline.draw(settings, &mut bounds).ok()?;
        }
        // All further metrics are 26.6 integers, as in the glyph loader.
        let fixed = |v: f32| (v * 64.).round() as i32;
        let (mut left, bottom, mut top) = (
            fixed(bounds.min[0]),
            fixed(bounds.min[1]),
            fixed(bounds.max[1]),
        );
        let upem = self.metrics(index).ok()?.units_per_em.max(1.);
        // The loader converts with a 16.16 scale in both directions.
        let factor = (f64::from(ppem) * 64. * 65536. / f64::from(upem)).round() as i64;
        let scale = |units: i32| ((i64::from(units) * factor + 0x8000) >> 16) as i32;
        let width = font
            .glyph_metrics(Size::unscaled(), LocationRef::new(&coords))
            .advance_width(gid)
            .map_or(0, |w| w.round() as i32);
        let mut design = Bounds::default();
        glyphs
            .get(gid)?
            .draw(
                DrawSettings::unhinted(Size::unscaled(), LocationRef::new(&coords)),
                &mut design,
            )
            .ok()?;
        let high = design.max[1].round() as i32;
        let extent = high - design.min[1].round() as i32;
        let bearing = font
            .vhea()
            .and_then(|_| font.vmtx())
            .ok()
            .and_then(|t| t.side_bearing(gid))
            .map(i32::from);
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
                (
                    floor(left + scale(-(width / 2))),
                    floor(top + scale(above - high)),
                )
            }
            Program::Bytecode => {
                let above = bearing.map_or_else(
                    || {
                        let units = |v: i32| (((i64::from(v) << 16) + factor / 2) / factor) as i32;
                        scale((line() - units(top - bottom)) / 2)
                    },
                    |b| scale(high + b) - top,
                );
                (left - scale(width) / 2, above)
            }
            Program::Postscript => {
                let above = bearing.map_or_else(
                    || {
                        let mut height = top - bottom;
                        if top > 0 {
                            height -= top;
                        } else if height < top {
                            height = top;
                        }
                        (height * 12 / 10 - height) / 2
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
    font: &'a FontRef<'a>,
    coords: &'a [NormalizedCoord],
    outlines: Option<OutlineGlyphCollection<'a>>,
    strike: Option<BitmapSize>,
    kind: Program,
    index: usize,
    size: f32,
    ppem: f32,
    upem: f32,
    bold: bool,
}

impl<'a> Painted<'a> {
    fn new(
        fonts: &'a FontSet,
        index: usize,
        size: f32,
        bold: bool,
        font: &'a FontRef<'a>,
        coords: &'a [NormalizedCoord],
    ) -> Self {
        Self {
            fonts,
            font,
            coords,
            outlines: None,
            strike: strike(font, size),
            kind: program(font),
            index,
            size,
            ppem: scaled_size(font, size),
            upem: font
                .head()
                .map_or(1., |h| f32::from(h.units_per_em().max(1))),
            bold,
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
            .and_then(|s| embedded(self.font, s, glyph));
        let mut width = if let Some(image) = &image {
            image.advance
        } else {
            let fitted = (self.kind == Program::Automatic)
                .then(|| self.automatic(caches.as_deref_mut().map(|c| &mut c.line_widths), glyph))
                .flatten();
            fitted.unwrap_or_else(|| quantized(units * self.ppem / self.upem).round())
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

    fn automatic(&mut self, cache: Option<&mut Widths>, glyph: GlyphId) -> Option<f32> {
        let glyphs = self
            .outlines
            .get_or_insert_with(|| self.font.outline_glyphs());
        if glyphs.require_interpreter() {
            return None;
        }
        let key = (self.index, self.size.to_bits());
        let mut local = Widths::default();
        let cache = cache.unwrap_or(&mut local);
        let hint = cache.hints(key, || {
            instance(self.font, glyphs, self.ppem, self.coords, true)
        })?;
        glyphs
            .get(glyph)?
            .draw(DrawSettings::hinted(hint, false), &mut Bounds::default())
            .ok()?
            .advance_width
            .filter(|v| v.is_finite() && *v >= 0.)
    }
}
