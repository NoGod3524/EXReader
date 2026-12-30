// SPDX-License-Identifier: MIT
//! Preserve SVG design coordinates until the final device transform. Both
//! ellipse primitives and path arcs expand to cubics, with distinct tangent
//! lengths and a maximum sweep of one quadrant per cubic.
#![allow(clippy::many_single_char_names)]

use super::{Node, PathSegment, Result, limit, malformed, unsupported};
use crate::graphics::PathPoint as Point;
use exreader_core::viewport::multiply_matrix;
use std::f64::consts::{FRAC_PI_2, TAU};

pub(super) fn transform(node: Node<'_, '_>, [sx, sy, ox, oy]: [f64; 4]) -> Result<[f64; 6]> {
    let mut matrix = [sx, 0., 0., sy, ox, oy];
    let transforms: Vec<_> = node
        .ancestors()
        .filter_map(|n| n.attribute("transform"))
        .collect();
    for value in transforms.into_iter().rev() {
        let m = value
            .parse::<svgtypes::Transform>()
            .map_err(|_| unsupported())?;
        matrix = multiply_matrix(matrix, [m.a, m.b, m.c, m.d, m.e, m.f]);
    }
    Ok(matrix)
}

pub(super) fn segments(node: Node<'_, '_>) -> Result<Option<Vec<PathSegment>>> {
    match node.tag_name().name() {
        "ellipse" | "circle" => ellipse(node).map(Some),
        "path" => parse(node.attribute("d").ok_or_else(malformed)?).map(Some),
        _ => Ok(None),
    }
}

fn ellipse(n: Node<'_, '_>) -> Result<Vec<PathSegment>> {
    let value = |name: &str| {
        n.attribute(name)
            .unwrap_or("0")
            .trim()
            .parse::<f64>()
            .map_err(|_| malformed())
    };
    let (x, y) = (value("cx")?, value("cy")?);
    let (rx, ry) = if n.tag_name().name() == "circle" {
        let r = value("r")?;
        (r, r)
    } else {
        let (rx, ry) = (value("rx")?, value("ry")?);
        (if rx > 0. { rx } else { ry }, if ry > 0. { ry } else { rx })
    };
    if !(rx > 0. && ry > 0.) {
        return Err(malformed());
    }
    let k = 0.552_284_749_830_793_6;
    Ok(vec![
        PathSegment::move_to(x + rx, y),
        PathSegment::cubic_to(x + rx, y + k * ry, x + k * rx, y + ry, x, y + ry),
        PathSegment::cubic_to(x - k * rx, y + ry, x - rx, y + k * ry, x - rx, y),
        PathSegment::cubic_to(x - rx, y - k * ry, x - k * rx, y - ry, x, y - ry),
        PathSegment::cubic_to(x + k * rx, y - ry, x + rx, y - k * ry, x + rx, y),
        PathSegment::close(),
    ])
}

fn parse(data: &str) -> Result<Vec<PathSegment>> {
    use svgtypes::PathSegment as S;
    let mut path = Vec::new();
    let mut pen = Point::default();
    let mut origin = pen;
    let mut cubic = None;
    let mut quad = None;
    for command in svgtypes::PathParser::from(data) {
        let command = command.map_err(|_| malformed())?;
        let p = |x, y| {
            if command.is_abs() {
                Point::new(x, y)
            } else {
                Point::new(x + pen.x, y + pen.y)
            }
        };
        let reflect = |q: Point| Point::new(2. * pen.x - q.x, 2. * pen.y - q.y);
        let prev_cubic = cubic.take();
        let prev_quad = quad.take();
        pen = match command {
            S::MoveTo { x, y, .. } => {
                origin = p(x, y);
                path.push(PathSegment::move_to(origin.x, origin.y));
                origin
            }
            S::ClosePath { .. } => {
                path.push(PathSegment::close());
                origin
            }
            S::LineTo { .. } | S::HorizontalLineTo { .. } | S::VerticalLineTo { .. } => {
                let end = match command {
                    S::LineTo { x, y, .. } => p(x, y),
                    S::HorizontalLineTo { x, .. } => Point::new(p(x, 0.).x, pen.y),
                    S::VerticalLineTo { y, .. } => Point::new(pen.x, p(0., y).y),
                    _ => unreachable!(),
                };
                path.push(PathSegment::line_to(end.x, end.y));
                end
            }
            S::CurveTo { x2, y2, x, y, .. } | S::SmoothCurveTo { x2, y2, x, y, .. } => {
                let a = if let S::CurveTo { x1, y1, .. } = command {
                    p(x1, y1)
                } else {
                    prev_cubic.map_or(pen, reflect)
                };
                let (b, end) = (p(x2, y2), p(x, y));
                cubic = Some(b);
                path.push(PathSegment::cubic_to(a.x, a.y, b.x, b.y, end.x, end.y));
                end
            }
            S::Quadratic { x, y, .. } | S::SmoothQuadratic { x, y, .. } => {
                let a = if let S::Quadratic { x1, y1, .. } = command {
                    p(x1, y1)
                } else {
                    prev_quad.map_or(pen, reflect)
                };
                let end = p(x, y);
                quad = Some(a);
                path.push(PathSegment::quad_to(a.x, a.y, end.x, end.y));
                end
            }
            S::EllipticalArc {
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
                ..
            } => {
                let end = p(x, y);
                arc(
                    &mut path,
                    pen,
                    end,
                    [rx.abs(), ry.abs()],
                    x_axis_rotation,
                    large_arc,
                    sweep,
                );
                end
            }
        };
        if path.len() > 65536 {
            return Err(limit());
        }
    }
    Ok(path)
}

fn arc(
    path: &mut Vec<PathSegment>,
    start: Point,
    end: Point,
    [mut rx, mut ry]: [f64; 2],
    degrees: f64,
    large: bool,
    sweep: bool,
) {
    if rx == 0. || ry == 0. || start == end {
        path.push(PathSegment::line_to(end.x, end.y));
        return;
    }
    // Convert endpoint parameters to the centre and two unit vectors.
    let (sn, cs) = degrees.to_radians().sin_cos();
    let (dx, dy) = ((start.x - end.x) / 2., (start.y - end.y) / 2.);
    let (x, y) = (cs * dx + sn * dy, -sn * dx + cs * dy);
    let factor = (x * x / (rx * rx) + y * y / (ry * ry)).sqrt().max(1.);
    rx *= factor;
    ry *= factor;
    let d = rx * rx * y * y + ry * ry * x * x;
    let k = ((rx * rx * ry * ry - rx * rx * y * y - ry * ry * x * x) / d)
        .max(0.)
        .sqrt()
        * if large == sweep { -1. } else { 1. };
    let (h, v) = (k * rx * y / ry, -k * ry * x / rx);
    let cx = cs * h - sn * v + start.x.midpoint(end.x);
    let cy = sn * h + cs * v + start.y.midpoint(end.y);
    let project = |x: f64, y: f64| {
        Point::new(
            cx + cs * rx * x - sn * ry * y,
            cy + sn * rx * x + cs * ry * y,
        )
    };
    let (a, b) = ((x - h) / rx, (y - v) / ry);
    let (c, d) = ((-x - h) / rx, (-y - v) / ry);
    let theta = b.atan2(a);
    let mut delta = (a * d - b * c).atan2(a * c + b * d);
    if !sweep && delta > 0. {
        delta -= TAU;
    }
    if sweep && delta < 0. {
        delta += TAU;
    }
    let count = ((delta.abs() / FRAC_PI_2).ceil() as u32).clamp(1, 4);
    let step = delta / f64::from(count);
    let t = (step * 0.5).tan();
    let alpha = step.sin() * ((4. + 3. * t * t).sqrt() - 1.) / 3.;
    for i in 0..count {
        let angle = theta + f64::from(i) * step;
        let (s0, c0) = angle.sin_cos();
        let (s1, c1) = (angle + step).sin_cos();
        let p = project(c0 - alpha * s0, s0 + alpha * c0);
        let q = project(c1 + alpha * s1, s1 - alpha * c1);
        let r = if i + 1 == count { end } else { project(c1, s1) };
        path.push(PathSegment::cubic_to(p.x, p.y, q.x, q.y, r.x, r.y));
    }
}
