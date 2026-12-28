// SPDX-License-Identifier: MIT
//! Normal grayscale grid fitting. Swash hints for horizontal LCD rendering,
//! which disables stem adjustment and is visible to font programs. Keep its
//! rasterizer, but draw hinted outlines for a single-channel surface.
use skrifa::{DrawMemory, GlyphId, PathSink, ScalerFont};
use std::sync::Arc;
use swash::zeno::{Point, Verb};

#[derive(Default)]
pub(super) struct Gray {
    instances: Vec<(usize, u32, Option<Arc<ScalerFont>>)>,
    pen: Pen,
}

impl Gray {
    pub(super) fn path(
        &mut self,
        font: &crate::text::FontSet,
        index: usize,
        size: f32,
        gid: u16,
    ) -> Option<(&[Point], &[Verb])> {
        let scale = size.to_bits();
        let hit = self
            .instances
            .iter()
            .position(|(i, s, _)| *i == index && *s == scale);
        if let Some(pos) = hit
            && self.instances[pos].2.is_none()
        {
            return None;
        }
        let pos = if let Some(pos) = hit {
            pos
        } else {
            let instance = font.scaler(index, size);
            if self.instances.len() >= 4 {
                self.instances.remove(0);
            }
            self.instances.push((index, scale, instance));
            self.instances.len() - 1
        };
        let instance = self.instances[pos].2.as_ref()?;
        self.pen.points.clear();
        self.pen.verbs.clear();
        instance
            .outline(GlyphId::new(u32::from(gid)))?
            .draw(DrawMemory::Scratch, &mut self.pen)
            .ok()?;
        Some((&self.pen.points, &self.pen.verbs))
    }
}

#[derive(Default)]
struct Pen {
    points: Vec<Point>,
    verbs: Vec<Verb>,
}
impl PathSink for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.points.push(Point::new(x, y));
        self.verbs.push(Verb::MoveTo);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.points.push(Point::new(x, y));
        self.verbs.push(Verb::LineTo);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.points.extend([Point::new(cx, cy), Point::new(x, y)]);
        self.verbs.push(Verb::QuadTo);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.points
            .extend([Point::new(ax, ay), Point::new(bx, by), Point::new(x, y)]);
        self.verbs.push(Verb::CurveTo);
    }
    fn close(&mut self) {
        self.verbs.push(Verb::Close);
    }
}
