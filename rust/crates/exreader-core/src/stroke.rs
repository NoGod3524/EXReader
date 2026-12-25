// SPDX-License-Identifier: MIT
//! Pen-space segment bodies and miter joins for flattened paths.
//!
//! Preserve the individual polygons when rasterizing. At a joint the
//! subdivision into spans affects rounding of the four coverage samples.
//! Winding is normalized after the transform so all pieces form a union.
use crate::error::{Error, Limits, Result};
use crate::viewport::apply_matrix;

type Point = [f64; 2];

/// A solid, butt-capped stroke in pen coordinates. The vertex budget spans
/// all subpaths in one drawing operation.
pub struct MiterStroke {
    matrix: [f64; 6],
    radius: f64,
    limit: f64,
    first: Option<Point>,
    previous: Option<Point>,
    vertices: usize,
}

impl MiterStroke {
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
            radius,
            limit: miter_limit * radius,
            first: None,
            previous: None,
            vertices: 0,
        })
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
        self.vertices += N;
        if self.vertices > 1_048_576 {
            return Err(Error::limit("Stroke vertex budget exceeded"));
        }
        for p in &mut points {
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
            emit(&points);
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
        if cross == 0. {
            return Ok(());
        }
        let side = if cross < 0. {
            self.radius
        } else {
            -self.radius
        };
        let offset = |[x, y]: Point| [center[0] - side * y, center[1] + side * x];
        let a = offset(incoming);
        let b = offset(outgoing);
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
        let x = -unit[1] * self.radius;
        let y = unit[0] * self.radius;
        self.polygon(
            [
                [a[0] + x, a[1] + y],
                [b[0] + x, b[1] + y],
                [b[0] - x, b[1] - y],
                [a[0] - x, a[1] - y],
            ],
            &mut emit,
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
