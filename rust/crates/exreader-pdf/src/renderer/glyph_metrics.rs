// SPDX-License-Identifier: MIT
//! Ink fitting is independent of W2 origins and writing advances.
use super::{
    Affine, Array, BezPath, Control, Dict, GlyphOutlineCollector, Metrics, Name, Result, Stream,
    check_cancelled,
};
use exreader_core::error::{Error, Limits};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{
        DrawSettings, Engine, GlyphStyles, HintingInstance, HintingOptions, OutlinePen, SmoothMode,
    },
    raw::TableProvider as _,
};

/// Read the integer design points before deriving on-curve midpoints. In a
/// small upright mask the controls are first fitted to the pixel grid. In
/// larger outlines the implied points belong to the font's original grid.
pub(super) fn embedded_path(
    glyph: &hayro_interpret::font::OutlineGlyph,
    width: Option<f64>,
    mask: Option<[f64; 2]>,
) -> Option<(BezPath, bool)> {
    use skrifa::raw::{
        tables::glyf::outline::{
            Outline, OutlinePlan, OutlineTables, PathContourStart, Unscaled, outline_to_path,
        },
        types::Point,
    };

    let data = glyph.font_data()?;
    let face = FontRef::new(data.data.as_ref().as_ref()).ok()?;
    let tables = OutlineTables::new(&face).ok()?;
    let units = f64::from(tables.units_per_em);
    if units == 0. {
        return None;
    }
    let mut outline = Outline::<Unscaled>::new();
    let id = GlyphId::new(glyph.glyph_id().to_u32());
    let raw = outline.load(&tables, id).ok()?;
    let advance = f64::from(raw.adjusted_advance_width());
    // The PDF already positions the pen. Fit the ink only, and leave a
    // missing or implicit advance alone.
    let fit = match width {
        Some(w) if w > 0. && w <= Limits::MAX_COORD && advance > 0. => {
            w * units / (1000. * advance)
        }
        _ => 1.,
    };
    let mut ink = Ink(BezPath::new());
    let start = PathContourStart::ScanBackward;
    if let Some([xx, yy]) = mask {
        const BIAS: f64 = 256. * 64.;
        let overlap = OutlinePlan::new(&tables, id).ok()?.has_overlaps;
        let samples = if overlap { 4. } else { 1. };
        let sx = 64. * (xx * 1000.) * fit / units;
        let sy = 64. * (yy * 1000.) / units;
        // The native mask origin lies below and to the left of every
        // point. Use a common positive offset so integer midpoint ties
        // round down even for descenders and negative side bearings.
        let mut points = Vec::with_capacity(raw.points().len());
        for p in raw.points() {
            let x = f64::from(p.x) * sx;
            let y = f64::from(p.y) * sy;
            if x.abs() > BIAS || y.abs() > BIAS {
                return None;
            }
            points.push(Point::new(
                ((x.round() + BIAS) * samples) as i32,
                ((y.round() + BIAS) * samples) as i32,
            ));
        }
        outline_to_path(&points, raw.flags(), raw.contours(), start, &mut ink).then_some(())?;
        let grid = Affine::scale_non_uniform(1. / (samples * 64. * xx), 1. / (samples * 64. * yy));
        let origin = Affine::translate((-BIAS * samples, -BIAS * samples));
        Some((grid * origin * ink.0, overlap))
    } else {
        raw.to_path(start, &mut ink).then_some(())?;
        let unit = 1000. / units;
        Some((Affine::scale_non_uniform(unit * fit, unit) * ink.0, false))
    }
}

/// Light hinting uses the host program, never the PDF text mapping. Cache
/// a single face and a bounded set of sizes for related runs on this page.
pub(super) struct HostHints {
    program: hayro_interpret::font::FontData,
    index: u32,
    styles: GlyphStyles,
    sizes: Vec<(u16, HintingInstance)>,
}

impl HostHints {
    pub(super) fn is_sans(name: &str) -> bool {
        let family = name
            .get(6..)
            .and_then(|n| n.strip_prefix('+'))
            .unwrap_or(name);
        matches!(
            family,
            "Helvetica"
                | "Helvetica-Bold"
                | "Helvetica-Oblique"
                | "Helvetica-BoldOblique"
                | "Arial"
                | "ArialMT"
                | "Arial-BoldMT"
                | "Arial-ItalicMT"
                | "Arial-BoldItalicMT"
        )
    }
    pub(super) fn select<'a>(
        cache: &'a mut Option<Self>,
        face: &FontRef<'_>,
        program: &hayro_interpret::font::FontData,
        index: u32,
        name: &str,
    ) -> Option<&'a mut Self> {
        if !Self::is_sans(name) {
            return None;
        }
        if cache.as_ref().is_none_or(|item| {
            item.index != index || !std::sync::Arc::ptr_eq(program, &item.program)
        }) {
            let os = face.os2().ok()?;
            if !(2..u16::MAX).contains(&os.version())
                || face.post().is_ok_and(|post| post.is_fixed_pitch() != 0)
                || (os.s_family_class() >> 8 != 8 && !matches!(os.panose_10(), [2, 11..=255, ..]))
                || !(0.55..=0.85).contains(
                    &(f64::from(os.s_cap_height()?) / f64::from(face.head().ok()?.units_per_em())),
                )
            {
                return None;
            }
            *cache = Some(Self {
                program: program.clone(),
                index,
                styles: GlyphStyles::new(&face.outline_glyphs()),
                sizes: Vec::new(),
            });
        }
        cache.as_mut()
    }

    pub(super) fn draw(&mut self, face: &FontRef<'_>, id: u32, em_y: f64) -> Option<BezPath> {
        let quarters = (em_y * 4.).round() as u16;
        let ppem = f64::from(quarters) * 0.25;
        let outlines = face.outline_glyphs();
        let slot = if let Some(i) = self.sizes.iter().position(|(q, _)| *q == quarters) {
            i
        } else {
            let instance = HintingInstance::new(
                &outlines,
                Size::new(ppem as f32),
                LocationRef::default(),
                HintingOptions {
                    engine: Engine::Auto(Some(self.styles.clone())),
                    target: SmoothMode::Light.into(),
                },
            )
            .ok()?;
            if self.sizes.len() == 8 {
                self.sizes.remove(0);
            }
            self.sizes.push((quarters, instance));
            self.sizes.len() - 1
        };
        let mut ink = Ink(BezPath::new());
        outlines
            .get(GlyphId::new(id))?
            .draw(DrawSettings::hinted(&self.sizes[slot].1, false), &mut ink)
            .ok()?;
        Some(Affine::scale_non_uniform(1000. / ppem, 1000. / em_y) * ink.0)
    }
}

/// Snap a narrow standard-width substitute only when the hinted ink
/// fits inside its advance and both side bearings total less than a pixel.
pub(super) fn fit_cell(
    path: &mut BezPath,
    em_x: f64,
    natural: f64,
    fit: f64,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    use hayro_interpret::kurbo::{PathEl, Point};
    let bounds = path.control_box();
    // FreeType uses 26.6 point coordinates and a 16.16 scale. Measure
    // bearings after hinting, before transforming the outline, and leave
    // the PDF advance and the already fitted vertical positions untouched.
    let units = em_x * 64. / 1000.;
    let left = (bounds.x0 * units).round();
    let right = (bounds.x1 * units).round();
    let advance = em_x * natural / 1000.;
    let cell = (advance * fit + 0.5).floor();
    if cell < 1.
        || right <= left
        || left < 0.
        || right > advance * 64.
        || (left / 64. + advance - right / 64.) * fit >= 1.
    {
        return Ok(false);
    }
    let scale = cell * 64. / (right - left);
    let shift = -(left * scale + 0.5).floor();
    let factor = (scale * 65536. + 0.5).floor() / 65536.;
    let adjust = |p: &mut Point| {
        p.x = (((p.x * units).round() * factor).round() + shift) / units;
    };
    for (i, el) in path.elements_mut().iter_mut().enumerate() {
        if i.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        match el {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => adjust(p),
            PathEl::QuadTo(a, b) => {
                adjust(a);
                adjust(b);
            }
            PathEl::CurveTo(a, b, c) => {
                adjust(a);
                adjust(b);
                adjust(c);
            }
            PathEl::ClosePath => {}
        }
    }
    Ok(true)
}

pub(super) fn fit_vertical(
    dict: &Dict<'_>,
    metrics: &Metrics,
    run: &mut GlyphOutlineCollector,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let Some(cid) = dict
        .get::<Array<'_>>(b"DescendantFonts")
        .and_then(|a| a.iter::<Dict<'_>>().next())
    else {
        return Ok(());
    };
    if cid.get::<Name<'_>>(b"Subtype").as_deref() != Some(b"CIDFontType2") {
        return Ok(());
    }
    let Some(stream) = cid
        .get::<Dict<'_>>(b"FontDescriptor")
        .and_then(|d| d.get::<Stream<'_>>(b"FontFile2"))
    else {
        return Ok(());
    };
    let Ok(data) = stream.decoded_data() else {
        return Ok(());
    };
    let name = cid.get::<Name<'_>>(b"BaseFont");
    let Some(face) = crate::text::alternates::face(&data, name.as_ref().map_or("", |n| n.as_str()))
    else {
        return Ok(());
    };
    let Ok(maxp) = face.maxp() else { return Ok(()) };
    let count = u32::from(maxp.num_glyphs());
    let horizontal = face.glyph_metrics(Size::new(1000.), LocationRef::default());
    let default = if dict.get::<Name<'_>>(b"Encoding").as_deref() == Some(b"Identity-V") {
        cid.get::<f64>(b"DW")
    } else {
        None
    };
    let missing = std::cell::OnceCell::new();
    let mut fallback_budget = Limits::MAX_ITEMS;
    for (i, glyph) in run.glyphs.iter_mut().enumerate() {
        if i.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        if glyph.glyph_id >= count {
            // Only invalid glyph indices select .notdef. A valid blank glyph
            // (for example a space) keeps its original empty path.
            glyph.glyph_id = 0;
            let outline = missing.get_or_init(|| notdef(&face));
            fallback_budget = fallback_budget
                .checked_sub(outline.elements().len())
                .ok_or_else(|| Error::limit("PDF missing glyph path budget exceeded"))?;
            glyph.outline = outline.clone();
            continue;
        }
        if glyph.glyph_id != 0
            && let Some(width) = metrics.declared_width(glyph.code).or(default)
            && width > 0.
            && width <= Limits::MAX_COORD
            && let Some(natural) = horizontal.advance_width(GlyphId::new(glyph.glyph_id))
            && natural > 0.
        {
            glyph.transform *= Affine::scale_non_uniform(width / f64::from(natural), 1.);
        }
    }
    Ok(())
}

/// Keep the PDF pen and CID advances. A missing character uses glyph 0
/// at its natural width. A present blank glyph (space) stays blank.
pub(super) fn fit_host_cids(
    bytes: &[u8],
    index: u32,
    run: &mut GlyphOutlineCollector,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let face = FontRef::from_index(bytes, index)
        .map_err(|_| Error::format("Invalid fallback font program"))?;
    let metrics = face.glyph_metrics(Size::new(1000.), LocationRef::default());
    let cmap = face.charmap();
    let missing = std::cell::OnceCell::new();
    let mut remaining = Limits::MAX_ITEMS;
    for (i, glyph) in run.glyphs.iter_mut().enumerate() {
        if i.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        // A CID is not an index into an unrelated host font. A Unicode
        // miss must not fall through to Identity's raw CID-to-GID mapping.
        let id = crate::text::carrier::japan_scalar(glyph.code)
            .filter(|&c| c != '\u{fffd}')
            .and_then(|c| cmap.map(c))
            .unwrap_or(GlyphId::new(0));
        if id.to_u32() == 0 {
            let path = missing.get_or_init(|| notdef(&face));
            remaining = remaining
                .checked_sub(path.elements().len())
                .ok_or_else(|| Error::limit("PDF missing glyph path budget exceeded"))?;
            glyph.outline = path.clone();
        } else if id.to_u32() != glyph.glyph_id {
            glyph.outline = host_outline(&face, id);
            remaining = remaining
                .checked_sub(glyph.outline.elements().len())
                .ok_or_else(|| Error::limit("PDF host glyph path budget exceeded"))?;
        }
        glyph.glyph_id = id.to_u32();
        if glyph.glyph_id != 0
            && let Some(natural) = metrics.advance_width(id)
            && natural > 0.
            && glyph.advance > 0.
            && glyph.advance <= Limits::MAX_COORD
        {
            glyph.transform *= Affine::scale_non_uniform(glyph.advance / f64::from(natural), 1.);
        }
    }
    Ok(())
}

fn notdef(face: &FontRef<'_>) -> BezPath {
    host_outline(face, GlyphId::new(0))
}

fn host_outline(face: &FontRef<'_>, id: GlyphId) -> BezPath {
    let mut ink = Ink(BezPath::new());
    if let Some(glyph) = face.outline_glyphs().get(id)
        && glyph
            .draw(
                DrawSettings::unhinted(Size::new(1000.), LocationRef::default()),
                &mut ink,
            )
            .is_ok()
    {
        ink.0
    } else {
        BezPath::new()
    }
}

struct Ink(BezPath);
fn point(x: f32, y: f32) -> (f64, f64) {
    (f64::from(x), f64::from(y))
}
impl OutlinePen for Ink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(point(x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(point(x, y));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to(point(cx, cy), point(x, y));
    }
    fn curve_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        self.0
            .curve_to(point(c1x, c1y), point(c2x, c2y), point(x, y));
    }
    fn close(&mut self) {
        self.0.close_path();
    }
}
