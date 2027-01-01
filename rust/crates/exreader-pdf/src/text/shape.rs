// SPDX-License-Identifier: MIT
//! Recover a CID only when a same-family host face has one matching scalar.
//! Font indices are local to each program. Compare scaled outlines instead.
use super::{FontQuery, InterpreterSettings, Metrics};
use exreader_core::error::{Control, Result, check_cancelled};
use hayro_interpret::{
    font::{FallbackFontQuery, OutlineGlyph},
    kurbo::{BezPath, PathEl, Point},
};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{DrawSettings, OutlinePen},
    raw::{TableProvider, tables::glyf::Glyph},
    string::StringId,
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Resolver {
    known: HashMap<(u128, String), Option<String>>,
    work: usize,
}
impl Resolver {
    pub(super) fn recover(
        &mut self,
        settings: &InterpreterSettings,
        metrics: &Metrics,
        glyph: &OutlineGlyph,
        control: Option<&Control<'_>>,
    ) -> Result<Option<String>> {
        let Some(name) = metrics.host_name.as_ref() else {
            return Ok(None);
        };
        if name.len() > 255 {
            return Ok(None);
        }
        let key = (glyph.identifier().glyph_key(), name.clone());
        if let Some(result) = self.known.get(&key) {
            return Ok(result.clone());
        }
        if self.known.len() >= 4096 || self.work >= 65536 {
            return Ok(None);
        }
        let mut status = Ok(());
        let result = self.lookup(settings, name, glyph, || {
            status = check_cancelled(control);
            status.is_ok()
        });
        status?;
        self.known.insert(key, result.clone());
        Ok(result)
    }
    fn lookup(
        &mut self,
        settings: &InterpreterSettings,
        name: &str,
        glyph: &OutlineGlyph,
        mut proceed: impl FnMut() -> bool,
    ) -> Option<String> {
        let query = FontQuery::Fallback(FallbackFontQuery {
            post_script_name: Some(name.into()),
            ..Default::default()
        });
        let (data, index) = (settings.font_resolver)(&query)?;
        let host = FontRef::from_index(data.as_ref().as_ref(), index).ok()?;
        if ![
            StringId::POSTSCRIPT_NAME,
            StringId::FAMILY_NAME,
            StringId::FULL_NAME,
        ]
        .into_iter()
        .any(|k| {
            host.localized_strings(k)
                .english_or_first()
                .is_some_and(|s| s.to_string().eq_ignore_ascii_case(name))
        }) {
            return None;
        }
        let id = GlyphId::new(glyph.glyph_id().to_u32());
        if id.to_u32() == 0 {
            return None;
        }
        let shape = glyph.outline();
        if shape.is_empty() || shape.elements().len() > 4096 {
            return None;
        }
        let embedded = glyph.font_data();
        let target_hint = embedded
            .as_ref()
            .and_then(|d| super::alternates::face(d.data.as_ref().as_ref(), name))
            .and_then(|f| hints(&f, id));
        let grid = f64::from(host.head().ok()?.units_per_em());
        let tolerance = if host.cff().is_ok() && grid.to_bits() != 1000f64.to_bits() && grid >= 256.
        {
            // One design unit per grid for rounded Type 2 operands.
            (1.0 + 1000. / grid).min(1000. / 256.)
        } else {
            0.
        };
        let paths = host.outline_glyphs();
        let mut matched = None;
        let mut hinted = None;
        let mut ambiguous = false;
        let mut duplicate_hint = false;
        for (index, ch) in super::alternates::mappings(&host, true)? {
            let gid = GlyphId::new(index);
            self.work += 1;
            if self.work > 65536 || (self.work.is_multiple_of(128) && !proceed()) {
                return None;
            }
            let Some(outline) = paths.get(gid) else {
                continue;
            };
            let mut pen = Pen::default();
            if outline
                .draw(
                    DrawSettings::unhinted(Size::new(1000.), LocationRef::default()),
                    &mut pen,
                )
                .is_err()
                || !same(&shape, &pen.0, tolerance)
            {
                continue;
            }
            ambiguous |= matched.as_ref().is_some_and(|v| v != &ch);
            matched = Some(ch.clone());
            if target_hint.is_some() && hints(&host, gid) == target_hint {
                duplicate_hint |= hinted.as_ref().is_some_and(|v| v != &ch);
                hinted = Some(ch);
            }
        }
        if ambiguous {
            if duplicate_hint { None } else { hinted }
        } else {
            matched
        }
    }
}

fn hints<'a>(face: &FontRef<'a>, glyph: GlyphId) -> Option<&'a [u8]> {
    let data = face
        .loca(None)
        .ok()?
        .get_glyf(glyph, &face.glyf().ok()?)
        .ok()??;
    let Glyph::Simple(simple) = data else {
        return None;
    };
    let instructions = simple.instructions();
    (!instructions.is_empty()).then_some(instructions)
}

fn same(source: &BezPath, reference: &BezPath, tolerance: f64) -> bool {
    let near =
        |a: &Point, b: &Point| (a.x - b.x).abs() <= tolerance && (a.y - b.y).abs() <= tolerance;
    source.elements().len() == reference.elements().len()
        && source
            .elements()
            .iter()
            .zip(reference.elements())
            .all(|(left, right)| match (left, right) {
                (PathEl::MoveTo(x), PathEl::MoveTo(y)) | (PathEl::LineTo(x), PathEl::LineTo(y)) => {
                    near(x, y)
                }
                (PathEl::QuadTo(x, u), PathEl::QuadTo(y, v)) => near(x, y) && near(u, v),
                (PathEl::CurveTo(x, u, start), PathEl::CurveTo(y, v, end)) => {
                    near(x, y) && near(u, v) && near(start, end)
                }
                (PathEl::ClosePath, PathEl::ClosePath) => true,
                _ => false,
            })
}

#[derive(Default)]
struct Pen(BezPath);
fn point(x: f32, y: f32) -> Point {
    Point::new(f64::from(x), f64::from(y))
}
impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(point(x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(point(x, y));
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to(point(a, b), point(x, y));
    }
    fn curve_to(&mut self, cx1: f32, cy1: f32, cx2: f32, cy2: f32, x: f32, y: f32) {
        self.0
            .curve_to(point(cx1, cy1), point(cx2, cy2), point(x, y));
    }
    fn close(&mut self) {
        self.0.close_path();
    }
}
