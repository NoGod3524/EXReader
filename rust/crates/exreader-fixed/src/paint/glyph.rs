// SPDX-License-Identifier: MIT
//! Device-space coverage for filled slide glyphs. Horizontal spans retain
//! fractional widths at each of four vertical samples per pixel.
use super::{Canvas, Error, PathPoint as Point, PathSegment, Result};
use exreader_reflow::graphics::PathVerb;

fn middle(a: Point, b: Point) -> Point {
    Point::new(a.x.midpoint(b.x), a.y.midpoint(b.y))
}

fn flat(start: Point, control: Point, end: Point) -> bool {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = dx * dx + dy * dy;
    let t = if len > 0. {
        (((control.x - start.x) * dx + (control.y - start.y) * dy) / len).clamp(0., 1.)
    } else {
        0.
    };
    let ex = control.x - (start.x + t * dx);
    let ey = control.y - (start.y + t * dy);
    ex * ex + ey * ey <= 0.125 * 0.125
}

struct Outline<'c, 'a> {
    canvas: &'c mut Canvas<'a>,
    edges: Vec<(Point, Point)>,
    steps: usize,
}

impl Outline<'_, '_> {
    fn curve(
        &mut self,
        start: Point,
        first: Point,
        second: Option<Point>,
        end: Point,
        depth: u8,
    ) -> Result<()> {
        self.steps += 1;
        if self.steps.is_multiple_of(256) {
            self.canvas.charge_work(256)?;
        }
        if depth > 32 || self.steps > 1_048_576 {
            return Err(Error::limit("Slide glyph exceeds curve budget"));
        }
        if flat(start, first, end) && second.is_none_or(|pt| flat(start, pt, end)) {
            if (end.y - start.y).abs() > 0. {
                self.edges.push((start, end));
            }
            return Ok(());
        }
        let left = middle(start, first);
        let right = middle(second.unwrap_or(first), end);
        if let Some(control) = second {
            let center = middle(first, control);
            let inner_left = middle(left, center);
            let inner_right = middle(center, right);
            let mid = middle(inner_left, inner_right);
            self.curve(start, left, Some(inner_left), mid, depth + 1)?;
            self.curve(mid, inner_right, Some(right), end, depth + 1)
        } else {
            let mid = middle(left, right);
            self.curve(start, left, None, mid, depth + 1)?;
            self.curve(mid, right, None, end, depth + 1)
        }
    }
}

pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    path: &[PathSegment],
    matrix: [f64; 6],
    color: u32,
) -> Result<()> {
    let transform = |point: Point| -> Result<Point> {
        let pos = Point::new(
            matrix[0] * point.x + matrix[2] * point.y + matrix[4],
            matrix[1] * point.x + matrix[3] * point.y + matrix[5],
        );
        if !pos.x.is_finite() || !pos.y.is_finite() {
            return Err(Error::argument("Invalid slide glyph coordinates"));
        }
        if pos.x.abs().max(pos.y.abs()) > 1e7 {
            return Err(Error::limit("Slide glyph coordinates exceed budget"));
        }
        Ok(pos)
    };
    canvas.charge_work(path.len())?;
    let mut outline = Outline {
        canvas,
        edges: Vec::new(),
        steps: 0,
    };
    let mut start = Point::default();
    let mut pen = start;
    for segment in path {
        let [first, second, last] = segment.points;
        let (control, other, end) = match segment.verb {
            PathVerb::Move => {
                outline.curve(pen, pen, None, start, 0)?;
                start = transform(first)?;
                pen = start;
                continue;
            }
            PathVerb::Line => (pen, None, transform(first)?),
            PathVerb::Close => (pen, None, start),
            PathVerb::Quad => (transform(first)?, None, transform(second)?),
            PathVerb::Cubic => (
                transform(first)?,
                Some(transform(second)?),
                transform(last)?,
            ),
        };
        outline.curve(pen, control, other, end, 0)?;
        pen = end;
    }
    outline.curve(pen, pen, None, start, 0)?;
    outline.canvas.charge_work(outline.steps % 256)?;
    let edges = outline.edges;
    let mut left = canvas.width();
    let mut top = canvas.height();
    let mut right = 0;
    let mut bottom = 0;
    for &(from, to) in &edges {
        left = left.min(from.x.min(to.x) as u32);
        top = top.min(from.y.min(to.y) as u32);
        right = right.max(from.x.max(to.x).ceil() as u32);
        bottom = bottom.max(from.y.max(to.y).ceil() as u32);
    }
    right = right.min(canvas.width());
    bottom = bottom.min(canvas.height());
    if left >= right || top >= bottom {
        return Ok(());
    }
    let width = right - left;
    let mut row = vec![0f32; width as usize];
    let mut mask = vec![0u8; width as usize];
    let mut crossings = Vec::new();
    for y in top..bottom {
        canvas.charge_work(4 * (width as usize + edges.len()))?;
        row.fill(0.);
        for offset in [0.125, 0.375, 0.625, 0.875] {
            let scan = f64::from(y) + offset;
            crossings.clear();
            for &(from, to) in &edges {
                if (from.y <= scan) != (to.y <= scan) {
                    let pos = from.x + (scan - from.y) / (to.y - from.y) * (to.x - from.x);
                    crossings.push((pos, if to.y > from.y { 1 } else { -1 }));
                }
            }
            canvas.charge_work(
                crossings.len() * (1 + crossings.len().next_power_of_two().ilog2() as usize),
            )?;
            crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            let mut previous = 0.;
            for &(pos, dir) in &crossings {
                let x = (pos - f64::from(left)).clamp(0., f64::from(width));
                if winding != 0 && x > previous {
                    let lo = previous as usize;
                    let hi = x.ceil() as usize;
                    for (index, alpha) in row[lo..hi].iter_mut().enumerate() {
                        let pixel = (index + lo) as f64;
                        *alpha += (x.min(pixel + 1.) - previous.max(pixel)) as f32;
                    }
                }
                winding += dir;
                previous = x;
            }
        }
        for (byte, coverage) in mask.iter_mut().zip(&row) {
            *byte = (coverage * 63.75 + 0.5) as u8;
        }
        canvas.blend_alpha_mask(
            left.cast_signed(),
            y.cast_signed(),
            width,
            1,
            &mask,
            color,
            None,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use exreader_core::error::Status;
    use exreader_reflow::graphics::CanvasConfig;

    fn target() -> Canvas<'static> {
        Canvas::create(&CanvasConfig {
            width: 3,
            height: 3,
            channels: 4,
            background: 0xffff_ffff,
            mask_budget: 0,
        })
        .unwrap()
    }
    #[test]
    fn signed_contours_clip_before_fractional_spans_are_blended() {
        let path = [
            PathSegment::move_to(-1.5, -1.),
            PathSegment::line_to(2.8, -1.),
            PathSegment::line_to(2.8, 3.),
            PathSegment::line_to(-1.5, 3.),
            PathSegment::close(),
            PathSegment::move_to(1., 0.),
            PathSegment::line_to(1., 2.),
            PathSegment::line_to(2., 2.),
            PathSegment::line_to(2., 0.),
            PathSegment::close(),
        ];
        let mut canvas = target();
        draw(&mut canvas, &path, [1., 0., 0., 1., 0., 0.], 255).unwrap();
        let values: Vec<_> = canvas.bitmap().pixels.iter().step_by(4).copied().collect();
        assert_eq!(values, [0, 255, 51, 0, 255, 51, 0, 0, 51]);
        let mut mirror = target();
        draw(&mut mirror, &path, [-1., 0., 0., 1., 3., 0.], 255).unwrap();
        let values: Vec<_> = mirror.bitmap().pixels.iter().step_by(4).copied().collect();
        assert_eq!(values, [51, 255, 0, 51, 255, 0, 51, 0, 0]);
    }
    #[test]
    fn glyph_scan_respects_canvas_work_limit() {
        let path = [
            PathSegment::move_to(0., 0.),
            PathSegment::line_to(3., 0.),
            PathSegment::line_to(3., 3.),
            PathSegment::close(),
        ];
        let mut canvas = target();
        canvas.set_work_budget(12).unwrap();
        assert_eq!(
            draw(&mut canvas, &path, [1., 0., 0., 1., 0., 0.], 255)
                .unwrap_err()
                .status,
            Status::Limit
        );
    }
}
