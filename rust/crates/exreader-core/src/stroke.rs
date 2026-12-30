// SPDX-License-Identifier: MIT
//! Pen-space segment bodies, joins and caps for flattened paths.
//!
//! Preserve the individual polygons when rasterizing. At a joint the
//! subdivision into spans affects rounding of the four coverage samples.
//! Winding is normalized after the transform so all pieces form a union.
use crate::error::{Error, Limits, Result};
use crate::viewport::apply_matrix;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

type Point = [f64; 2];

/// Cap at either end of an open subpath.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    /// Stop at the end point.
    Butt,
    /// Add a semicircle, or a disc for a zero-length line.
    Round,
    /// Extend by half the stroke width.
    Square,
}

/// Join between consecutive non-empty line segments.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Join {
    /// Intersect the outside edges, subject to the miter limit.
    Miter,
    /// Approximate a circular sector in pen coordinates.
    Round,
    /// Connect the outside edges directly.
    Bevel,
}

/// The original butt-capped, miter-joined pen.
pub type MiterStroke = Stroke;

/// A pen for flattened paths. The vertex budget spans all subpaths
/// in one drawing operation, including the pieces of a dashed line.
pub struct Stroke {
    cap: Cap,
    join: Join,
    arc_step: f64,
    arc_cos2: f64,
    budget: usize,
    matrix: [f64; 6],
    radius: f64,
    limit: f64,
    first: Option<Point>,
    previous: Option<Point>,
    vertices: usize,
}

impl Stroke {
    /// Construct a pen and its device transform.
    pub fn new(matrix: [f64; 6], width: f64, miter_limit: f64) -> Result<Self> {
        if !width.is_finite()
            || width <= 0.
            || width > Limits::MAX_COORD
            || !(1. ..=Limits::MAX_COORD).contains(&miter_limit)
        {
            return Err(Error::argument("Invalid stroke width or miter limit"));
        }
        let radius = width * 0.5;
        Ok(Self {
            matrix,
            cap: Cap::Butt,
            join: Join::Miter,
            arc_step: 0.,
            arc_cos2: 0.,
            budget: 1_048_576,
            radius,
            limit: miter_limit * radius,
            first: None,
            previous: None,
            vertices: 0,
        })
    }

    /// Set the cap and join style. Round edges are tessellated to a
    /// device-space tolerance of one eighth of a pixel.
    #[must_use]
    pub fn with_style(mut self, cap: Cap, join: Join) -> Self {
        self.cap = cap;
        self.join = join;
        if cap == Cap::Round || join == Join::Round {
            let [xx, yx, xy, yy, ..] = self.matrix;
            let stretch = xx.hypot(yx) + xy.hypot(yy);
            let ratio = 0.125 / (self.radius * stretch);
            self.arc_step = if ratio < 1e-4 {
                (8. * ratio).sqrt()
            } else {
                2. * (1. - ratio).max(-1.).acos()
            }
            .min(FRAC_PI_2);
            self.arc_cos2 = if self.arc_step < FRAC_PI_2 {
                (1.999 * self.arc_step).cos()
            } else {
                -2.
            };
        }
        self
    }

    /// Restrict the shared vertex budget for smaller drawing surfaces.
    #[must_use]
    pub fn with_vertex_limit(mut self, limit: usize) -> Self {
        self.budget = self.budget.min(limit);
        self
    }

    /// Expand one open or closed contour. Empty segments do not change
    /// the tangent, but a repeated point may still produce a round dot.
    pub fn subpath(
        &mut self,
        points: &[Point],
        closed: bool,
        mut emit: impl FnMut(&[Point]),
    ) -> Result<()> {
        self.end_open();
        if points.len() < 2 {
            return Ok(());
        }
        let start = points[0];
        let end = points[points.len() - 1];
        for pair in points.windows(2) {
            self.edge(pair[0], pair[1], &mut emit)?;
        }
        if closed {
            self.edge(end, start, &mut emit)?;
        }
        if let (Some(first), Some(last)) = (self.first, self.previous) {
            if closed {
                return self.close(start, emit);
            }
            match self.cap {
                Cap::Butt => {}
                Cap::Round => {
                    self.arc(start, first[0].atan2(-first[1]), PI, false, &mut emit)?;
                    self.arc(end, last[0].atan2(-last[1]) - PI, PI, false, &mut emit)?;
                }
                Cap::Square => {
                    for (p, dir, distance) in
                        [(start, first, -self.radius), (end, last, self.radius)]
                    {
                        let q = [p[0] + dir[0] * distance, p[1] + dir[1] * distance];
                        self.body(p, q, dir, &mut emit)?;
                    }
                }
            }
        } else if self.cap == Cap::Round {
            self.arc(start, 0., TAU, true, &mut emit)?;
        }
        self.end_open();
        Ok(())
    }

    fn arc(
        &mut self,
        center: Point,
        angle: f64,
        sweep: f64,
        full: bool,
        emit: &mut impl FnMut(&[Point]),
    ) -> Result<()> {
        let needed = (sweep.abs() / self.arc_step).ceil().max(2.);
        if !needed.is_finite() || needed > self.budget.saturating_sub(self.vertices + 2) as f64 {
            return Err(Error::limit("Stroke arc vertex budget exceeded"));
        }
        let parts = needed as usize;
        let count = if full { parts } else { parts + 2 };
        let mut small = [[0.; 2]; 32];
        let mut large;
        let points = if count <= small.len() {
            &mut small[..count]
        } else {
            large = vec![[0.; 2]; count];
            &mut large
        };
        let (mut sin, mut cos) = angle.sin_cos();
        let (ds, dc) = (sweep / parts as f64).sin_cos();
        if !full {
            points[0] = center;
        }
        for p in &mut points[usize::from(!full)..] {
            *p = [center[0] + self.radius * cos, center[1] + self.radius * sin];
            (sin, cos) = (sin * dc + cos * ds, cos * dc - sin * ds);
        }
        self.emit_polygon(points, emit)
    }

    /// Number of polygon vertices processed, including degenerate joins.
    pub fn vertices(&self) -> usize {
        self.vertices
    }

    /// End an open contour. Its caps are the ends of the segment bodies.
    pub fn end_open(&mut self) {
        self.previous = None;
        self.first = None;
    }

    fn polygon<const N: usize>(
        &mut self,
        mut points: [Point; N],
        emit: &mut impl FnMut(&[Point]),
    ) -> Result<()> {
        self.emit_polygon(&mut points, emit)
    }

    fn emit_polygon(
        &mut self,
        points: &mut [Point],
        emit: &mut impl FnMut(&[Point]),
    ) -> Result<()> {
        self.vertices += points.len();
        if self.vertices > self.budget {
            return Err(Error::limit("Stroke vertex budget exceeded"));
        }
        for p in points.iter_mut() {
            let (x, y) = apply_matrix(self.matrix, p[0], p[1]);
            if !x.is_finite() || !y.is_finite() {
                return Err(Error::argument("Invalid stroke coordinate"));
            }
            if x.abs().max(y.abs()) > Limits::MAX_COORD {
                return Err(Error::limit("Stroke coordinates exceed budget"));
            }
            *p = [x, y];
        }
        let [x, y] = points[0];
        let area: f64 = points[1..]
            .windows(2)
            .map(|pair| {
                let [bx, by] = pair[0];
                let [cx, cy] = pair[1];
                (bx - x) * (cy - y) - (by - y) * (cx - x)
            })
            .sum();
        if area != 0. {
            if area < 0. {
                points.reverse();
            }
            emit(points);
        }
        Ok(())
    }

    fn join(
        &mut self,
        center: Point,
        incoming: Point,
        outgoing: Point,
        emit: &mut impl FnMut(&[Point]),
    ) -> Result<()> {
        let cross = incoming[0] * outgoing[1] - incoming[1] * outgoing[0];
        let dot = incoming[0] * outgoing[0] + incoming[1] * outgoing[1];
        if cross == 0. && dot > 0. {
            return Ok(());
        }
        let side = if cross.is_sign_negative() {
            self.radius
        } else {
            -self.radius
        };
        let normal = |[x, y]: Point| [-side * y, side * x];
        let left = normal(incoming);
        let right = normal(outgoing);
        let a = [center[0] + left[0], center[1] + left[1]];
        let b = [center[0] + right[0], center[1] + right[1]];
        if self.join == Join::Round {
            // Short two-segment sectors use the normalized bisector directly.
            if dot > -0.5 && dot >= self.arc_cos2 {
                let x = left[0] + right[0];
                let y = left[1] + right[1];
                let squared = x * x + y * y;
                if squared > 0. {
                    let distance_scale = self.radius / squared.sqrt();
                    let middle = [
                        center[0] + x * distance_scale,
                        center[1] + y * distance_scale,
                    ];
                    return self.polygon([center, a, middle, b], emit);
                }
            }
            return self.arc(
                center,
                left[1].atan2(left[0]),
                cross.atan2(dot),
                false,
                emit,
            );
        }
        if self.join == Join::Bevel || cross == 0. {
            return self.polygon([center, a, b], emit);
        }
        let t = ((b[0] - a[0]) * outgoing[1] - (b[1] - a[1]) * outgoing[0]) / cross;
        let tip = [a[0] + t * incoming[0], a[1] + t * incoming[1]];
        let dx = tip[0] - center[0];
        let dy = tip[1] - center[1];
        if dx * dx + dy * dy <= self.limit * self.limit {
            self.polygon([center, a, tip, b], emit)
        } else {
            self.polygon([center, a, b], emit)
        }
    }

    /// Emit the preceding join and the new body as closed polygons in
    /// device space. An empty segment does not change the pen direction.
    pub fn edge(&mut self, a: Point, b: Point, mut emit: impl FnMut(&[Point])) -> Result<()> {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = (dx * dx + dy * dy).sqrt();
        if len == 0. {
            return Ok(());
        }
        let unit = [dx / len, dy / len];
        if let Some(previous) = self.previous {
            self.join(a, previous, unit, &mut emit)?;
        } else {
            self.first = Some(unit);
        }
        self.previous = Some(unit);
        self.body(a, b, unit, &mut emit)
    }

    fn body(
        &mut self,
        a: Point,
        b: Point,
        unit: Point,
        emit: &mut impl FnMut(&[Point]),
    ) -> Result<()> {
        let x = -unit[1] * self.radius;
        let y = unit[0] * self.radius;
        self.polygon(
            [
                [a[0] + x, a[1] + y],
                [b[0] + x, b[1] + y],
                [b[0] - x, b[1] - y],
                [a[0] - x, a[1] - y],
            ],
            emit,
        )
    }

    /// Join the last segment to the first after the caller has emitted
    /// the edge returning to the start of the contour.
    pub fn close(&mut self, start: Point, mut emit: impl FnMut(&[Point])) -> Result<()> {
        if let (Some(last), Some(first)) = (self.previous.take(), self.first.take()) {
            self.join(start, last, first, &mut emit)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflected_corners_and_subpaths_keep_independent_joins() {
        let mut pen = MiterStroke::new([1., 0., 0., -1., 0., 4.], 2., 1.).unwrap();
        let mut sizes = Vec::new();
        let mut emit = |points: &[Point]| {
            sizes.push(points.len());
            let area = points
                .iter()
                .zip(points.iter().cycle().skip(1))
                .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
                .sum::<f64>();
            assert!(area > 0.);
        };
        pen.edge([0., 0.], [2., 0.], &mut emit).unwrap();
        pen.edge([2., 0.], [2., 0.], &mut emit).unwrap();
        pen.edge([2., 0.], [2., 2.], &mut emit).unwrap();
        pen.end_open();
        pen.edge([1., 1.], [3., 1.], &mut emit).unwrap();
        assert_eq!(sizes, [4, 3, 4, 4]);
        assert_eq!(pen.vertices(), 15);
    }
}
