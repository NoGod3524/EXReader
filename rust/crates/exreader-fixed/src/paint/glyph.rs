// SPDX-License-Identifier: MIT
//! Device-space coverage for filled slide paths. Horizontal spans retain
//! fractional widths at each of four vertical samples per pixel.
use super::{Canvas, DrawStyle, Error, PathPoint as Point, PathSegment, PathStroke, Result};
use exreader_core::stroke::MiterStroke as Stroke;
use exreader_reflow::graphics::PathVerb;

type Edge = (Point, Point);

fn stroke_edges(edges: &mut Vec<Edge>, points: &[[f64; 2]]) {
    let [x, y] = points[points.len() - 1];
    let mut from = Point::new(x, y);
    for &[x, y] in points {
        let to = Point::new(x, y);
        if (from.y - to.y).abs() > 0. {
            edges.push((from, to));
        }
        from = to;
    }
}

fn middle(a: Point, b: Point) -> Point {
    Point::new(a.x.midpoint(b.x), a.y.midpoint(b.y))
}

fn flat(start: Point, control: Point, end: Point, limit: f64) -> bool {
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
    ex * ex + ey * ey <= limit
}

struct Outline<'c, 'a> {
    canvas: &'c mut Canvas<'a>,
    edges: Vec<Edge>,
    stroke: Option<Stroke>,
    limit: f64,
    steps: usize,
}

impl Outline<'_, '_> {
    fn close(&mut self, pen: Point, start: Point) -> Result<()> {
        self.curve(pen, pen, None, start, 0)?;
        if let Some(stroke) = &mut self.stroke {
            stroke.close([start.x, start.y], |points| {
                stroke_edges(&mut self.edges, points);
            })?;
        }
        Ok(())
    }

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
        if flat(start, first, end, self.limit)
            && second.is_none_or(|pt| flat(start, pt, end, self.limit))
        {
            if let Some(stroke) = &mut self.stroke {
                stroke.edge([start.x, start.y], [end.x, end.y], |points| {
                    stroke_edges(&mut self.edges, points);
                })?;
            } else if (end.y - start.y).abs() > 0. {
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

fn transform(point: Point, matrix: [f64; 6]) -> Result<Point> {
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
}

fn flatten(
    canvas: &mut Canvas<'_>,
    path: &[PathSegment],
    matrix: [f64; 6],
    line: Option<PathStroke>,
) -> Result<Vec<Edge>> {
    // Fill curves are flattened in device pixels. The stroke's tolerance
    // is measured before its shape-space width is transformed.
    let (local, tolerance, stroke) = if let Some(line) = line {
        let scale = matrix[0].hypot(matrix[1]) + matrix[2].hypot(matrix[3]);
        (
            super::IDENTITY,
            0.125 / scale.max(1.),
            Some(Stroke::new(matrix, line.width, line.miter_limit)?),
        )
    } else {
        (matrix, 0.125, None)
    };
    let transform = |point| transform(point, local);
    canvas.charge_work(path.len())?;
    let mut outline = Outline {
        canvas,
        edges: Vec::new(),
        steps: 0,
        limit: tolerance * tolerance,
        stroke,
    };
    let mut start = Point::default();
    let mut pen = start;
    for segment in path {
        let [first, second, last] = segment.points;
        let (control, other, end) = match segment.verb {
            PathVerb::Move => {
                outline.close(pen, start)?;
                start = transform(first)?;
                pen = start;
                continue;
            }
            PathVerb::Line => (pen, None, transform(first)?),
            PathVerb::Close => {
                outline.close(pen, start)?;
                pen = start;
                continue;
            }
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
    outline.close(pen, start)?;
    outline.canvas.charge_work(outline.steps % 256)?;
    if let Some(stroke) = outline.stroke {
        outline.canvas.charge_work(stroke.vertices() * 4)?;
    }
    Ok(outline.edges)
}

fn coverage(
    canvas: &mut Canvas<'_>,
    edges: &[Edge],
    left: u32,
    y: u32,
    mask: &mut [u8],
    row: &mut [f32],
    crossings: &mut Vec<(f64, i32)>,
) -> Result<()> {
    let width = mask.len() as u32;
    canvas.charge_work(4 * (width as usize + edges.len()))?;
    row.fill(0.);
    for offset in [0.125, 0.375, 0.625, 0.875] {
        let scan = f64::from(y) + offset;
        crossings.clear();
        for &(from, to) in edges {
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
        for &(pos, dir) in crossings.iter() {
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
    for (byte, coverage) in mask.iter_mut().zip(row.iter()) {
        *byte = (coverage * 63.75 + 0.5) as u8;
    }
    Ok(())
}

pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    path: &[PathSegment],
    matrix: [f64; 6],
    color: u32,
) -> Result<()> {
    let edges = flatten(canvas, path, matrix, None)?;
    render(canvas, &edges, &[], color)
}

pub(super) fn draw_stroke(
    canvas: &mut Canvas<'_>,
    path: &[PathSegment],
    matrix: [f64; 6],
    style: &DrawStyle,
) -> Result<()> {
    let stroke = flatten(canvas, path, matrix, Some(style.line))?;
    render(canvas, &stroke, &[], style.stroke)
}

pub(super) fn draw_bold(
    canvas: &mut Canvas<'_>,
    path: &[PathSegment],
    matrix: [f64; 6],
    style: &DrawStyle,
) -> Result<()> {
    let fill = flatten(canvas, path, matrix, None)?;
    let stroke = flatten(canvas, path, matrix, Some(style.line))?;
    render(canvas, &fill, &stroke, style.fill)
}

fn bounds<'a>(canvas: &Canvas<'_>, edges: impl Iterator<Item = &'a Edge>) -> [u32; 4] {
    let mut left = canvas.width();
    let mut top = canvas.height();
    let mut right = 0;
    let mut bottom = 0;
    for &(from, to) in edges {
        left = left.min(from.x.min(to.x) as u32);
        top = top.min(from.y.min(to.y) as u32);
        right = right.max(from.x.max(to.x).ceil() as u32);
        bottom = bottom.max(from.y.max(to.y).ceil() as u32);
    }
    right = right.min(canvas.width());
    bottom = bottom.min(canvas.height());
    [left.min(right), top.min(bottom), right, bottom]
}

pub(super) fn clip(canvas: &mut Canvas<'_>, path: &[PathSegment], matrix: [f64; 6]) -> Result<()> {
    let edges = flatten(canvas, path, matrix, None)?;
    let area @ [left, top, right, bottom] = bounds(canvas, edges.iter());
    let width = (right - left) as usize;
    let len = width * (bottom - top) as usize;
    canvas.charge_work(len)?;
    let mut mask = vec![0; len];
    let mut row = vec![0.; width];
    let mut crossings = Vec::new();
    for (y, line) in (top..bottom).zip(mask.chunks_mut(width.max(1))) {
        coverage(canvas, &edges, left, y, line, &mut row, &mut crossings)?;
    }
    canvas.clip_alpha_mask(area, &mask)
}

fn render(canvas: &mut Canvas<'_>, edges: &[Edge], stroke: &[Edge], color: u32) -> Result<()> {
    let [left, top, right, bottom] = bounds(canvas, edges.iter().chain(stroke));
    if left >= right || top >= bottom {
        return Ok(());
    }
    let width = right - left;
    let mut row = vec![0f32; width as usize];
    let mut mask = vec![0u8; width as usize];
    let mut stroke_mask = if stroke.is_empty() {
        Vec::new()
    } else {
        vec![0u8; width as usize]
    };
    let mut crossings = Vec::new();
    for y in top..bottom {
        coverage(canvas, edges, left, y, &mut mask, &mut row, &mut crossings)?;
        if !stroke.is_empty() {
            coverage(
                canvas,
                stroke,
                left,
                y,
                &mut stroke_mask,
                &mut row,
                &mut crossings,
            )?;
            canvas.blend_outline_row(
                left.cast_signed(),
                y.cast_signed(),
                &mask,
                &stroke_mask,
                color,
            )?;
            continue;
        }
        // A simple vector fill converts opacity times coverage to a byte
        // before source-over. Compound strokes above retain both masks.
        let opacity = color & 255;
        if opacity != 255 {
            for byte in &mut mask {
                *byte = (u32::from(*byte) * opacity / 255) as u8;
            }
        }
        canvas.blend_alpha_mask(
            left.cast_signed(),
            y.cast_signed(),
            width,
            1,
            &mask,
            color | 255,
            None,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::{IDENTITY, draw_line};
    use exreader_core::error::Status;
    use exreader_reflow::graphics::{CanvasConfig, DRAW_FILL, DRAW_STROKE};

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
    fn table_rules_cover_both_sides_of_the_grid_line_equally() {
        let mut canvas = target();
        // A reversed horizontal rule and a quarter-turned copy.
        for matrix in [IDENTITY, [0., 1., -1., 0., 3., 0.]] {
            draw_line(
                &mut canvas,
                Point::new(3., 1.),
                Point::new(0., 1.),
                255,
                1.,
                matrix,
            )
            .unwrap();
        }
        let red: Vec<_> = canvas.bitmap().pixels.iter().step_by(4).copied().collect();
        assert_eq!(red, [127, 63, 63, 127, 63, 63, 255, 127, 127]);
    }

    #[test]
    fn mitered_box_outline_keeps_fractional_inside_and_outside_edges() {
        let mut canvas = target();
        let path = crate::paint::geometry_path(crate::paint::Geometry::Rect, 2., 2.);
        let style = DrawStyle {
            flags: DRAW_STROKE,
            line: PathStroke {
                width: 1.,
                miter_limit: 4.,
                ..PathStroke::default()
            },
            ..DrawStyle::default()
        };
        crate::PresentationSink::draw_path(&mut canvas, &path, [1., 0., 0., 1., 1., 1.], &style)
            .unwrap();
        // The outer corner covers one quarter, the two sides one half,
        // and the inner corners three quarters of their respective pixels.
        let red: Vec<_> = canvas.bitmap().pixels.iter().step_by(4).copied().collect();
        assert_eq!(red, [191, 127, 127, 127, 64, 64, 127, 64, 64]);
    }

    #[test]
    fn partial_fill_opacity_is_quantized_before_blending() {
        let path = [
            PathSegment::move_to(0., 0.),
            PathSegment::line_to(1.75, 0.),
            PathSegment::line_to(1.75, 2.),
            PathSegment::line_to(0., 2.),
            PathSegment::close(),
        ];
        let mut canvas = target();
        draw(&mut canvas, &path, IDENTITY, 128).unwrap();
        // Three-quarter coverage is 191. The native byte alpha is
        // floor(191 * 128 / 255) = 95 on white paper.
        let red: Vec<_> = canvas.bitmap().pixels.iter().step_by(4).copied().collect();
        assert_eq!(red, [127, 160, 255, 127, 160, 255, 255, 255, 255]);
    }

    #[test]
    fn curved_image_clip_uses_the_same_coverage_as_a_solid_fill() {
        let path = [
            PathSegment::move_to(-1.25, 0.5),
            PathSegment::quad_to(3., 0., 1.625, 2.75),
            PathSegment::line_to(0., 2.),
            PathSegment::close(),
        ];
        let mut clipped = target();
        let mut filled = target();
        clip(&mut clipped, &path, IDENTITY).unwrap();
        clipped.fill_rect(0., 0., 3., 3., 255).unwrap();
        draw(&mut filled, &path, IDENTITY, 255).unwrap();
        assert_eq!(filled.bitmap().pixels, clipped.bitmap().pixels);
    }

    #[test]
    fn synthetic_bold_strokes_in_design_space_before_shear_and_reflection() {
        let path = [
            PathSegment::move_to(0., 0.),
            PathSegment::quad_to(12., 100., 50., 25.),
            PathSegment::line_to(50., 0.),
            PathSegment::close(),
        ];
        let matrix = [0.025, 0., 0.003, -0.03, 0.5, 2.5];
        // Native exr_canvas_path with the slide renderer's 25-unit stroke.
        // Reducing the miter limit bevels both sharp corners.
        for (limit, red) in [
            (10., [224, 147, 255, 88, 22, 235, 82, 39, 241]),
            (1., [224, 147, 255, 88, 22, 236, 89, 41, 244]),
        ] {
            let style = DrawStyle {
                flags: DRAW_FILL | DRAW_STROKE,
                line: PathStroke {
                    width: 25.,
                    miter_limit: limit,
                    ..PathStroke::default()
                },
                ..DrawStyle::default()
            };
            let mut canvas = target();
            draw_bold(&mut canvas, &path, matrix, &style).unwrap();
            let values: Vec<_> = canvas.bitmap().pixels.iter().step_by(4).copied().collect();
            assert_eq!(values, red);
        }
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
