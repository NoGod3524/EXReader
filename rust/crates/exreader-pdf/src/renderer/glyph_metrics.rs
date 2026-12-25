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
    outline::{DrawSettings, OutlinePen},
    raw::TableProvider as _,
};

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
