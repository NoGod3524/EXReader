// SPDX-License-Identifier: MIT

//! Split a flattened centreline in pen space. Keep the original vertices
//! inside an uninterrupted dash, including the seam of a closed contour.

use exreader_core::error::{Error, Result};
use std::ops::Range;

type Point = [f64; 2];
const MAX_POINTS: usize = 1_048_576;

pub(super) struct Dashes<'a> {
    lengths: &'a [f64],
    initial: Cursor,
    points: Vec<Point>,
    spans: Vec<Range<usize>>,
    remaining: usize,
}

#[derive(Clone, Copy)]
struct Cursor {
    index: usize,
    left: f64,
}

impl Cursor {
    fn advance(&mut self, lengths: &[f64]) {
        self.index += 1;
        self.left = lengths[self.index % lengths.len()];
    }

    fn on(self) -> bool {
        self.index.is_multiple_of(2)
    }
}

impl<'a> Dashes<'a> {
    pub(super) fn new(lengths: &'a [f64], phase: f64) -> Result<Self> {
        if lengths.len() > 1024 {
            return Err(Error::limit("Too many stroke dashes"));
        }
        let mut period: f64 = lengths.iter().sum();
        if !phase.is_finite()
            || phase.abs() > 1e12
            || period <= 0.
            || lengths.iter().any(|v| !(0. ..=1e7).contains(v))
        {
            return Err(Error::argument("Invalid dash pattern or phase"));
        }
        if !lengths.len().is_multiple_of(2) {
            period *= 2.;
        }
        let mut offset = phase.rem_euclid(period);
        let mut initial = Cursor {
            index: 0,
            left: lengths[0],
        };
        // A phase can land exactly on a zero-length dash. Leave it for
        // the first transition so a round cap still produces a dot.
        while offset > 0. {
            if offset < initial.left {
                initial.left -= offset;
                break;
            }
            offset -= initial.left;
            initial.advance(lengths);
            if initial.index > 2 * lengths.len() {
                return Err(Error::limit("Dash phase exceeds coordinate precision"));
            }
        }
        Ok(Self {
            lengths,
            initial,
            points: Vec::new(),
            spans: Vec::new(),
            remaining: MAX_POINTS,
        })
    }

    fn append(&mut self, a: Point, b: Point, continuing: bool) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(if continuing { 1 } else { 2 })
            .ok_or_else(|| Error::limit("Dash vertex budget exceeded"))?;
        if continuing {
            let last = self.spans.last_mut().expect("active dash");
            last.end += 1;
        } else {
            let start = self.points.len();
            self.spans.push(start..start + 2);
            self.points.push(a);
        }
        self.points.push(b);
        Ok(())
    }

    fn transitions(&mut self, cursor: &mut Cursor, point: Point) -> Result<()> {
        while cursor.left == 0. {
            if cursor.on() && self.lengths[cursor.index % self.lengths.len()] == 0. {
                self.append(point, point, false)?;
            }
            cursor.advance(self.lengths);
        }
        Ok(())
    }

    // Distinguish an exact endpoint from a last representable step.
    // A tolerance here would eat short dashes or close an open seam.
    #[allow(clippy::float_cmp)]
    pub(super) fn split(
        &mut self,
        source: &[Point],
        closed: bool,
        mut emit: impl FnMut(&[Point], bool) -> Result<()>,
    ) -> Result<()> {
        if source.len() < 2 {
            return Ok(());
        }
        self.points.clear();
        self.spans.clear();
        let mut cursor = self.initial;
        let mut current = source[0];
        let mut active = false;
        let mut moved = false;
        self.transitions(&mut cursor, current)?;
        for &end in source[1..].iter().chain(closed.then_some(&source[0])) {
            let mut left = (end[0] - current[0]).hypot(end[1] - current[1]);
            while left > 0. {
                self.transitions(&mut cursor, current)?;
                let eps = 16. * f64::EPSILON * left.max(cursor.left).max(1.);
                let amount = left.min(cursor.left);
                let rest = left - amount;
                let t = amount / left;
                let next = if rest < eps {
                    end
                } else {
                    [
                        current[0] + (end[0] - current[0]) * t,
                        current[1] + (end[1] - current[1]) * t,
                    ]
                };
                if next == current
                    && amount == cursor.left
                    && amount < self.lengths[cursor.index % self.lengths.len()]
                    && rest < left
                {
                    // The last fraction of a dash may round to the vertex.
                    cursor.left = 0.;
                    active = false;
                    continue;
                }
                if rest == left || next == current {
                    return Err(Error::limit("Dash length is below coordinate precision"));
                }
                if cursor.on() {
                    self.append(current, next, active)?;
                }
                current = next;
                moved = true;
                cursor.left -= amount;
                if cursor.left < eps {
                    cursor.left = 0.;
                }
                active = cursor.on() && cursor.left > 0.;
                left = if next == end { 0. } else { rest };
            }
        }
        self.transitions(&mut cursor, current)?;
        if !moved && cursor.on() {
            self.append(current, current, false)?;
        }
        let mut closed_span = None;
        if closed {
            let nonempty = |range: &Range<usize>| {
                let path = &self.points[range.clone()];
                path[1..].iter().any(|p| *p != path[0])
            };
            if let (Some(first), Some(last)) = (
                self.spans.iter().position(nonempty),
                self.spans.iter().rposition(nonempty),
            ) && self.points[self.spans[first].start] == source[0]
                && self.points[self.spans[last].end - 1] == source[0]
            {
                if first == last {
                    closed_span = Some(first);
                } else {
                    let start = self.points.len();
                    self.points.extend_from_within(self.spans[last].clone());
                    self.points
                        .extend_from_within(self.spans[first].start + 1..self.spans[first].end);
                    self.spans[last] = start..self.points.len();
                    self.spans.remove(first);
                }
            }
        }
        for (i, span) in self.spans.iter().enumerate() {
            emit(&self.points[span.clone()], closed_span == Some(i))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dots_odd_cycles_and_negative_offsets() {
        let mut dashed = Dashes::new(&[0., 2.], -1.).unwrap();
        let mut result = Vec::new();
        dashed
            .split(&[[0., 0.], [3., 0.]], false, |p, closed| {
                assert!(!closed);
                result.push(p.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(result, [vec![[1., 0.]; 2], vec![[3., 0.]; 2]]);
        result.clear();
        Dashes::new(&[2.], 1.)
            .unwrap()
            .split(&[[0., 0.], [6., 0.]], false, |p, _| {
                result.push(p.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(result, [vec![[0., 0.], [1., 0.]], vec![[3., 0.], [5., 0.]]]);
    }

    #[test]
    fn seam_has_one_join_and_no_extra_caps() {
        let points = [[0., 0.], [2., 0.], [2., 2.], [0., 2.]];
        let mut result = Vec::new();
        Dashes::new(&[4., 2.], 0.)
            .unwrap()
            .split(&points, true, |p, closed| {
                assert!(!closed);
                result.push(p.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(result, [vec![[0., 2.], [0., 0.], [2., 0.], [2., 2.]]]);
        Dashes::new(&[10., 5.], 0.)
            .unwrap()
            .split(&points, true, |p, closed| {
                assert!(closed);
                assert_eq!(p.len(), 5);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn invalid_and_unrepresentable_lengths_are_bounded() {
        assert!(Dashes::new(&[0., 0.], 0.).is_err());
        assert!(Dashes::new(&[f64::INFINITY], 0.).is_err());
        let mut dashed = Dashes::new(&[1e-20, 1.], 0.).unwrap();
        assert!(
            dashed
                .split(&[[100., 0.], [101., 0.]], false, |_, _| Ok(()))
                .is_err()
        );
    }
}
