// SPDX-License-Identifier: MIT
//! Structural checks for COLR v1 paint graphs. The paint interpreter tolerates
//! damaged color lines, while the SDK reports them before drawing starts.
use super::{invalid, limit, mode};
use exreader_core::error::{Control, Result, check_cancelled};
use skrifa::color::Extend;
use skrifa::raw::tables::colr::{ColorLine, Colr, Paint, VarColorLine};
use skrifa::raw::tables::variations::DeltaSetIndex;
use skrifa::raw::types::F2Dot14;
use skrifa::raw::{ReadError, TableProvider};
use skrifa::{FontRef, GlyphId};

const MAX_DEPTH: usize = 64;
const MAX_PAINTS: usize = 4096;
const MAX_STOPS: usize = 256;

type Read<T> = std::result::Result<T, ReadError>;

/// The root of the COLR v1 graph of `gid`. Damaged tables are no missing graph.
pub(crate) fn root<'a>(colr: &Colr<'a>, gid: GlyphId) -> Read<Option<Paint<'a>>> {
    let Some(list) = colr.base_glyph_list().transpose()? else {
        return Ok(None);
    };
    let records = list.base_glyph_paint_records();
    let found = records.binary_search_by(|record| GlyphId::from(record.glyph_id()).cmp(&gid));
    let Some(record) = found.ok().and_then(|at| records.get(at)) else {
        return Ok(None);
    };
    record.paint(list.offset_data()).map(Some)
}

/// Validate the COLR v1 graph of `gid`. Glyphs without one are accepted.
pub(super) fn graph(
    face: &FontRef<'_>,
    gid: GlyphId,
    coords: &[F2Dot14],
    control: Option<&Control<'_>>,
) -> Result<()> {
    let colr = face.colr().map_err(|_| invalid())?;
    let Some(root) = root(&colr, gid).map_err(|_| invalid())? else {
        return Ok(());
    };
    Validator {
        colr: &colr,
        coords,
        control,
        visited: 0,
        active: Vec::new(),
    }
    .visit(&root)
}

fn check_line(extend: Extend, offsets: impl ExactSizeIterator<Item = f64>) -> Result<()> {
    if offsets.len() > MAX_STOPS {
        return Err(limit());
    }
    if offsets.len() == 0 || !matches!(extend, Extend::Pad | Extend::Repeat | Extend::Reflect) {
        return Err(invalid());
    }
    let mut previous = 0.0;
    for offset in offsets {
        if !(previous..=1.0).contains(&offset) {
            return Err(invalid());
        }
        previous = offset;
    }
    Ok(())
}

/// Depth-first walk. Any error ends it, so `active` is only unwound for paints
/// that validate.
struct Validator<'a, 'c> {
    colr: &'a Colr<'a>,
    coords: &'a [F2Dot14],
    control: Option<&'a Control<'c>>,
    visited: usize,
    /// Table addresses of the paints from the root to the current one.
    active: Vec<usize>,
}

impl Validator<'_, '_> {
    fn fixed(line: Read<ColorLine<'_>>) -> Result<()> {
        let line = line.map_err(|_| invalid())?;
        check_line(
            line.extend(),
            line.color_stops()
                .iter()
                .map(|stop| f64::from(stop.stop_offset().to_f32())),
        )
    }

    fn variable(&self, line: Read<VarColorLine<'_>>) -> Result<()> {
        let line = line.map_err(|_| invalid())?;
        let store = self.colr.item_variation_store().transpose().ok().flatten();
        let map = self.colr.var_index_map().transpose().ok().flatten();
        check_line(
            line.extend(),
            line.color_stops().iter().map(|stop| {
                let offset = f64::from(stop.stop_offset().to_f32());
                let base = stop.var_index_base();
                let Some(store) = store.as_ref().filter(|_| base != u32::MAX) else {
                    return offset;
                };
                let index = map
                    .as_ref()
                    .and_then(|m| m.get(base).ok())
                    .unwrap_or(DeltaSetIndex {
                        outer: (base >> 16) as u16,
                        inner: base as u16,
                    });
                // Deltas for stop offsets are in F2Dot14 units.
                store
                    .compute_delta(index, self.coords)
                    .map_or(offset, |delta| offset + delta.to_f64() / 16_384.0)
            }),
        )
    }

    fn child(&mut self, paint: Read<Paint<'_>>) -> Result<()> {
        self.visit(&paint.map_err(|_| invalid())?)
    }

    fn visit(&mut self, paint: &Paint<'_>) -> Result<()> {
        check_cancelled(self.control)?;
        let address = paint.offset_data().as_bytes().as_ptr() as usize;
        if self.active.contains(&address) {
            return Err(invalid());
        }
        if self.active.len() > MAX_DEPTH || self.visited >= MAX_PAINTS {
            return Err(limit());
        }
        self.visited += 1;
        self.active.push(address);
        let colr = self.colr;
        match paint {
            Paint::ColrLayers(p) => {
                let list = colr
                    .layer_list()
                    .transpose()
                    .map_err(|_| invalid())?
                    .ok_or_else(invalid)?;
                let start = p.first_layer_index() as usize;
                for i in start..start.saturating_add(usize::from(p.num_layers())) {
                    self.child(list.paints().get(i))?;
                }
            }
            Paint::ColrGlyph(p) => {
                let root = root(colr, p.glyph_id().into())
                    .map_err(|_| invalid())?
                    .ok_or_else(invalid)?;
                self.visit(&root)?;
            }
            Paint::Composite(p) => {
                mode(p.composite_mode())?;
                self.child(p.source_paint())?;
                self.child(p.backdrop_paint())?;
            }
            Paint::Solid(_) | Paint::VarSolid(_) => {}
            Paint::LinearGradient(p) => Self::fixed(p.color_line())?,
            Paint::RadialGradient(p) => Self::fixed(p.color_line())?,
            Paint::SweepGradient(p) => Self::fixed(p.color_line())?,
            Paint::VarLinearGradient(p) => self.variable(p.color_line())?,
            Paint::VarRadialGradient(p) => self.variable(p.color_line())?,
            Paint::VarSweepGradient(p) => self.variable(p.color_line())?,
            Paint::Glyph(p) => self.child(p.paint())?,
            Paint::Glyph2(p) => self.child(p.paint())?,
            Paint::Transform(p) => self.child(p.paint())?,
            Paint::VarTransform(p) => self.child(p.paint())?,
            Paint::Translate(p) => self.child(p.paint())?,
            Paint::VarTranslate(p) => self.child(p.paint())?,
            Paint::Scale(p) => self.child(p.paint())?,
            Paint::VarScale(p) => self.child(p.paint())?,
            Paint::ScaleAroundCenter(p) => self.child(p.paint())?,
            Paint::VarScaleAroundCenter(p) => self.child(p.paint())?,
            Paint::ScaleUniform(p) => self.child(p.paint())?,
            Paint::VarScaleUniform(p) => self.child(p.paint())?,
            Paint::ScaleUniformAroundCenter(p) => self.child(p.paint())?,
            Paint::VarScaleUniformAroundCenter(p) => self.child(p.paint())?,
            Paint::Rotate(p) => self.child(p.paint())?,
            Paint::VarRotate(p) => self.child(p.paint())?,
            Paint::RotateAroundCenter(p) => self.child(p.paint())?,
            Paint::VarRotateAroundCenter(p) => self.child(p.paint())?,
            Paint::Skew(p) => self.child(p.paint())?,
            Paint::VarSkew(p) => self.child(p.paint())?,
            Paint::SkewAroundCenter(p) => self.child(p.paint())?,
            Paint::VarSkewAroundCenter(p) => self.child(p.paint())?,
        }
        self.active.pop();
        Ok(())
    }
}
