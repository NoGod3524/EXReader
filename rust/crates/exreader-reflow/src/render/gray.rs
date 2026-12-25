// SPDX-License-Identifier: MIT
//! Normal grayscale grid fitting for outlines without a native hint program.
//! Swash uses horizontal LCD metrics, which disable stem adjustment. Keep
//! its rasterizer, but draw automatic hints for a single-channel surface.
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{DrawSettings, Engine, HintingInstance, OutlinePen},
};
use swash::zeno::{Point, Verb};

#[derive(Default)]
pub(super) struct Gray {
    instances: Vec<(usize, u32, Option<HintingInstance>)>,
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
        let src = font.source(index).ok()?;
        let face = FontRef::from_index(&src.data, src.collection_index()).ok()?;
        let glyphs = face.outline_glyphs();
        let pos = if let Some(pos) = hit {
            pos
        } else {
            let instance = if glyphs.prefer_interpreter() || glyphs.require_interpreter() {
                None
            } else {
                let coords = font
                    .normalized_coords(index)
                    .unwrap_or_default()
                    .iter()
                    .copied()
                    .map(NormalizedCoord::from_bits)
                    .collect::<Vec<_>>();
                HintingInstance::new(
                    &glyphs,
                    Size::new(size),
                    LocationRef::new(&coords),
                    Engine::Auto(None),
                )
                .ok()
            };
            if self.instances.len() >= 4 {
                self.instances.remove(0);
            }
            self.instances.push((index, scale, instance));
            self.instances.len() - 1
        };
        let instance = self.instances[pos].2.as_ref()?;
        self.pen.points.clear();
        self.pen.verbs.clear();
        glyphs
            .get(GlyphId::new(u32::from(gid)))?
            .draw(DrawSettings::hinted(instance, false), &mut self.pen)
            .ok()?;
        Some((&self.pen.points, &self.pen.verbs))
    }
}

#[derive(Default)]
struct Pen {
    points: Vec<Point>,
    verbs: Vec<Verb>,
}
impl OutlinePen for Pen {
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
