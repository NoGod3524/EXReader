// SPDX-License-Identifier: MIT
//! Format 2 anchors refer to numbered points of the fitted glyph.
//! Use the same scaler as the painter, including its variation coordinates.

use super::{Fault, GlyphId, Read, Run};
use skrifa::{
    DrawMemory, PathSink,
    raw::{model::glyph::outline::UnscaledOutlineSink, tables::glyf::PointFlags},
};

impl Run<'_> {
    pub(super) fn contour_point(&mut self, glyph: u32, index: usize) -> Read<Option<[f32; 2]>> {
        if glyph >= self.glyphs {
            return Err(Fault::Table);
        }
        if self.fonts.faces[self.font_index].decorations.bitmap_only
            || self
                .fonts
                .embedded_bitmap(self.font_index, glyph, self.size)
                .is_some()
        {
            return Ok(None);
        }
        let Some(scaler) = self.fonts.scaler(self.font_index, self.size) else {
            return Ok(None);
        };
        let id = GlyphId::new(glyph);
        let Some(outline) = scaler.outline(id) else {
            return Ok(None);
        };
        let outlines = scaler.font().outline_glyphs();
        let raw = outlines.get(id).ok_or(Fault::Table)?;
        self.charge(
            raw.required_memory_size_unscaled()
                .saturating_add(outline.required_memory_size()),
        )?;
        let mut target = Target {
            index,
            ..Target::default()
        };
        raw.draw_unscaled(DrawMemory::Scratch, &mut target)
            .map_err(|_| Fault::Table)?;
        self.charge(target.points)?;
        if target.index >= target.flags.len() {
            return Ok(None);
        }
        let mut pen = AnchorPen {
            target,
            cursor: 0,
            value: None,
        };
        outline
            .draw(DrawMemory::Scratch, &mut pen)
            .map_err(|_| Fault::Table)?;
        Ok(pen.value)
    }
}

/// Keep only the contour containing the requested point. An invalid index
/// leaves the anchor's design coordinates in effect.
#[derive(Default)]
struct Target {
    index: usize,
    contour: usize,
    found: bool,
    flags: Vec<PointFlags>,
    points: usize,
}

impl UnscaledOutlineSink for Target {
    fn start_contour(&mut self) {}

    fn point(&mut self, _: i32, _: i32, flags: PointFlags) {
        self.points += 1;
        if !self.found {
            self.flags.push(flags);
        }
    }

    fn end_contour(&mut self) {
        if self.found {
            return;
        }
        if self.index < self.flags.len() {
            self.found = true;
        } else {
            self.contour += 1;
            self.index -= self.flags.len();
            self.flags.clear();
        }
    }
}

/// Count only stored points. A pair of adjacent quadratic controls inserts
/// an implied endpoint in the path, which has no OpenType point number.
struct AnchorPen {
    target: Target,
    cursor: usize,
    value: Option<[f32; 2]>,
}

impl AnchorPen {
    fn point(&mut self, x: f32, y: f32, on_curve: bool) {
        if self.target.contour != 0 || self.value.is_some() {
            return;
        }
        if let Some(flags) = self.target.flags.get(self.cursor)
            && flags.is_on_curve() == on_curve
        {
            if self.cursor == self.target.index {
                self.value = Some([x, y]);
            }
            self.cursor += 1;
        }
    }
}

impl PathSink for AnchorPen {
    fn move_to(&mut self, x: f32, y: f32) {
        // FreeType starts at the final on-curve point if the first point
        // is a control. Two off-curve ends give an unnumbered start.
        if self.target.contour == 0 && self.target.flags[0].is_off_curve() {
            let last = self.target.flags.len() - 1;
            if self.target.index == last && self.target.flags[last].is_on_curve() {
                self.value = Some([x, y]);
            }
        } else {
            self.point(x, y, true);
        }
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.point(x, y, true);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.point(a, b, false);
        self.point(x, y, true);
    }
    fn curve_to(&mut self, cx1: f32, cy1: f32, cx2: f32, cy2: f32, x: f32, y: f32) {
        self.point(cx1, cy1, false);
        self.point(cx2, cy2, false);
        self.point(x, y, true);
    }
    fn close(&mut self) {
        self.target.contour = self.target.contour.saturating_sub(1);
    }
}
