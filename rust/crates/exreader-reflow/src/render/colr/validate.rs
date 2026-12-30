// SPDX-License-Identifier: MIT
//! Structural checks for COLR v1 paint graphs. The paint interpreter tolerates
//! damaged color lines, while the SDK reports them before drawing starts.
use super::{invalid, limit, mode};
use exreader_core::error::{Control, Result, check_cancelled};
use skrifa::color::Extend;
use skrifa::raw::tables::colr::{
    ColorLine, Colr, Paint, PaintLinearGradient, PaintRadialGradient, VarColorLine,
};
use skrifa::raw::tables::variations::DeltaSetIndex;
use skrifa::raw::types::F2Dot14;
use skrifa::raw::{ReadError, TableProvider};
use skrifa::{FontRef, GlyphId};

pub(super) const MAX_DEPTH: usize = 64;
const MAX_GLYPHS: usize = 16;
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

/// A glyph filled by a fixed linear gradient can use the encoded color line
/// and all three points directly. Keep variable paints with the interpreter.
pub(super) enum Graph<'font> {
    Linear(GlyphId, PaintLinearGradient<'font>),
    Interpreted {
        radials: Vec<Option<PaintRadialGradient<'font>>>,
        round_translation: bool,
    },
}

/// Validate all nodes before choosing a drawing path.
pub(super) fn graph<'font>(
    face: &FontRef<'font>,
    gid: GlyphId,
    coords: &[F2Dot14],
    control: Option<&Control<'_>>,
) -> Result<Graph<'font>> {
    let colr = face.colr().map_err(|_| invalid())?;
    let Some(root) = root(&colr, gid).map_err(|_| invalid())? else {
        return Ok(Graph::Interpreted {
            radials: Vec::new(),
            round_translation: false,
        });
    };
    let mut validator = Validator {
        colr: &colr,
        coords,
        control,
        visited: 0,
        glyph_depth: 1,
        active: Vec::new(),
        radials: Vec::new(),
        variable_translation: false,
        affine: false,
    };
    validator.visit(&root)?;
    let direct = match root {
        Paint::Glyph(p) => Some((p.glyph_id().into(), p.paint())),
        Paint::Glyph2(p) => Some((p.glyph_id().into(), p.paint())),
        _ => None,
    };
    if let Some((glyph, Ok(Paint::LinearGradient(paint)))) = direct {
        return Ok(Graph::Linear(glyph, paint));
    }
    Ok(Graph::Interpreted {
        radials: validator.radials,
        // A general affine can also look like a pure shift in the painter
        // but its translation really is fractional (16.16).
        round_translation: validator.variable_translation && !validator.affine,
    })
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

/// Depth-first walk with independent limits for paint nodes and base glyphs.
struct Validator<'font, 'a, 'c> {
    colr: &'a Colr<'font>,
    radials: Vec<Option<PaintRadialGradient<'font>>>,
    variable_translation: bool,
    affine: bool,
    coords: &'a [F2Dot14],
    control: Option<&'a Control<'c>>,
    visited: usize,
    /// Nested base glyphs, including the one requested by the caller.
    glyph_depth: usize,
    /// Table addresses of the paints from the root to the current one.
    active: Vec<usize>,
}

impl<'font> Validator<'font, '_, '_> {
    fn fixed(line: Read<ColorLine<'_>>) -> Result<()> {
        let line = line.map_err(|_| invalid())?;
        check_line(
            line.extend(),
            line.color_stops()
                .iter()
                .map(|stop| f64::from(stop.stop_offset().to_f32())),
        )
    }

    // The first two deltas belong to p0. Only reject variable gradients
    // when the resolved coordinates are known, never from defaults alone.
    fn variable_origins(&self, base: u32, points: [i16; 4]) -> Option<bool> {
        if base == u32::MAX {
            return Some(points == [0; 4]);
        }
        let store = self.colr.item_variation_store().transpose().ok()??;
        let map = self.colr.var_index_map().transpose().ok()?;
        for (offset, value) in (2..=5).zip(points) {
            let n = base.checked_add(offset)?;
            let index = match &map {
                Some(map) => map.get(n).ok()?,
                None => DeltaSetIndex {
                    outer: (n >> 16) as u16,
                    inner: n as u16,
                },
            };
            let delta = store.compute_delta(index, self.coords)?.to_f64();
            if f64::from(value) + delta != 0.0 {
                return Some(false);
            }
        }
        Some(true)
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

    fn child(&mut self, paint: Read<Paint<'font>>) -> Result<()> {
        self.visit(&paint.map_err(|_| invalid())?)
    }

    fn visit(&mut self, paint: &Paint<'font>) -> Result<()> {
        check_cancelled(self.control)?;
        if self.active.len() >= MAX_DEPTH || self.visited >= MAX_PAINTS {
            return Err(limit());
        }
        let address = paint.offset_data().as_bytes().as_ptr() as usize;
        if self.active.contains(&address) {
            return Err(invalid());
        }
        self.visited += 1;
        self.active.push(address);
        let result = self.visit_node(paint);
        self.active.pop();
        result
    }

    fn visit_node(&mut self, paint: &Paint<'font>) -> Result<()> {
        let colr = self.colr;
        self.variable_translation |= matches!(paint, Paint::VarTranslate(_));
        self.affine |= matches!(paint, Paint::Transform(_) | Paint::VarTransform(_));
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
                if self.glyph_depth >= MAX_GLYPHS {
                    return Err(limit());
                }
                let root = root(colr, p.glyph_id().into())
                    .map_err(|_| invalid())?
                    .ok_or_else(invalid)?;
                self.glyph_depth += 1;
                let result = self.visit(&root);
                self.glyph_depth -= 1;
                result?;
            }
            Paint::Composite(p) => {
                mode(p.composite_mode())?;
                self.child(p.backdrop_paint())?;
                self.child(p.source_paint())?;
            }
            Paint::Solid(_) | Paint::VarSolid(_) => {}
            Paint::LinearGradient(p) => {
                // Either endpoint may be the origin, but the SDK rejects
                // a gradient for which both p1 and p2 are the origin.
                if [p.x1(), p.y1(), p.x2(), p.y2()]
                    .iter()
                    .all(|v| v.to_i16() == 0)
                {
                    return Err(invalid());
                }
                Self::fixed(p.color_line())?;
            }
            Paint::RadialGradient(p) => {
                Self::fixed(p.color_line())?;
                self.radials.push(Some(p.clone()));
            }
            Paint::SweepGradient(p) => Self::fixed(p.color_line())?,
            Paint::VarLinearGradient(p) => {
                let points =
                    [p.x1(), p.y1(), p.x2(), p.y2()].map(skrifa::raw::types::FWord::to_i16);
                if self.variable_origins(p.var_index_base(), points) == Some(true) {
                    return Err(invalid());
                }
                self.variable(p.color_line())?;
            }
            Paint::VarRadialGradient(p) => {
                self.variable(p.color_line())?;
                self.radials.push(None);
            }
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
        Ok(())
    }
}
