// SPDX-License-Identifier: MIT

//! Device-space fills and clip masks, including SVG and COLR outlines.
//! Curve subdivision uses the distance to the finite chord. Rounding a
//! control point to f32 before this step can change the chosen subdivision.

use super::{Bounds, FillRule, PathPoint as Point, PathSegment, PathVerb};
use exreader_core::{
    error::{Error, Limits, Result},
    scanlines::{self, RawEdge},
    viewport::apply_matrix,
};

fn midpoint(a: Point, b: Point) -> Point {
    Point::new(a.x.midpoint(b.x), a.y.midpoint(b.y))
}

fn within_chord(start: Point, control: Point, end: Point) -> bool {
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let denom = dx * dx + dy * dy;
    let t = if denom == 0. {
        0.
    } else {
        (((control.x - start.x) * dx + (control.y - start.y) * dy) / denom).clamp(0., 1.)
    };
    let x = control.x - (start.x + t * dx);
    let y = control.y - (start.y + t * dy);
    x * x + y * y <= 0.125 * 0.125
}

#[derive(Default)]
struct Contours {
    edges: Vec<RawEdge>,
    points: usize,
}

impl Contours {
    fn line(&mut self, a: Point, b: Point) -> Result<()> {
        self.points += 1;
        if self.points > 1_048_576 {
            return Err(Error::limit("Path subdivision exceeds point budget"));
        }
        if (a.y - b.y) != 0. {
            self.edges.push(RawEdge {
                x0: a.x,
                y0: a.y,
                x1: b.x,
                y1: b.y,
            });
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
        if within_chord(start, first, end) && second.is_none_or(|p| within_chord(start, p, end)) {
            return self.line(start, end);
        }
        if depth == 32 {
            return Err(Error::limit("Path curve exceeds subdivision depth"));
        }
        let left = midpoint(start, first);
        if let Some(second) = second {
            let centre = midpoint(first, second);
            let right = midpoint(second, end);
            let a = midpoint(left, centre);
            let b = midpoint(centre, right);
            let m = midpoint(a, b);
            self.curve(start, left, Some(a), m, depth + 1)?;
            self.curve(m, b, Some(right), end, depth + 1)
        } else {
            let right = midpoint(first, end);
            let m = midpoint(left, right);
            self.curve(start, left, None, m, depth + 1)?;
            self.curve(m, right, None, end, depth + 1)
        }
    }
}

pub(in super::super) fn fill_coverage(
    region: Bounds,
    segments: &[PathSegment],
    matrix: [f64; 6],
    rule: FillRule,
    mut charge: impl FnMut(usize) -> Result<()>,
) -> Result<Vec<u8>> {
    if region.is_empty() {
        return Ok(Vec::new());
    }
    let project = |p: Point| {
        if !(p.x.abs() <= Limits::MAX_COORD && p.y.abs() <= Limits::MAX_COORD) {
            return Err(Error::argument("Invalid vector path coordinates"));
        }
        let (x, y) = apply_matrix(matrix, p.x, p.y);
        if !(x.abs() <= Limits::MAX_COORD && y.abs() <= Limits::MAX_COORD) {
            return Err(Error::limit("Transformed path exceeds coordinate range"));
        }
        Ok(Point::new(x, y))
    };
    let mut path = Contours::default();
    let mut origin = None;
    let mut pen = Point::default();
    for (index, s) in segments.iter().enumerate() {
        if index % 1024 == 0 {
            charge(0)?;
        }
        let [a, b, c] = s.points;
        match s.verb {
            PathVerb::Move => {
                if let Some(first) = origin {
                    path.line(pen, first)?;
                }
                pen = project(a)?;
                origin = Some(pen);
            }
            PathVerb::Close => {
                if let Some(first) = origin {
                    path.line(pen, first)?;
                    pen = first;
                }
            }
            _ if origin.is_none() => return Err(Error::argument("Missing vector path origin")),
            PathVerb::Line => {
                let end = project(a)?;
                path.line(pen, end)?;
                pen = end;
            }
            PathVerb::Quad => {
                let end = project(b)?;
                path.curve(pen, project(a)?, None, end, 0)?;
                pen = end;
            }
            PathVerb::Cubic => {
                let end = project(c)?;
                path.curve(pen, project(a)?, Some(project(b)?), end, 0)?;
                pen = end;
            }
        }
    }
    if let Some(first) = origin {
        path.line(pen, first)?;
    }
    charge(path.points)?;
    scanlines::coverage(
        [region.left(), region.top(), region.width(), region.height()],
        &path.edges,
        rule == FillRule::EvenOdd,
        4,
        |active| charge(active * 4),
    )
}
