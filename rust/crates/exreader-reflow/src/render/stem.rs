// SPDX-License-Identifier: MIT
//! Exact pixel coverage for sheared rectangular stems. Intersections are
//! rounded down in 24.8 device space before integrating each trapezoid.
use super::{Content, Source, SwashImage, Vector};
use swash::zeno::Placement;

const UNIT: i64 = 256;
const DOUBLE_UNIT: i64 = 2 * UNIT;

struct Edge {
    x0: i64,
    y0: i64,
    dx: i64,
    dy: i64,
}

impl Edge {
    // Twice the part of the pixel to the right of an ascending edge.
    fn area(&self, x: i64, low: i64, high: i64) -> i64 {
        let project = |y: i64| self.x0 + ((y - self.y0) * self.dx).div_euclid(self.dy);
        let start = project(low) - x;
        if start >= UNIT {
            return 0;
        }
        let end = project(high) - x;
        if end <= 0 {
            return (high - low) * DOUBLE_UNIT;
        }
        let cross = |column: i64| {
            (self.y0 + ((column - self.x0) * self.dy).div_euclid(self.dx)).clamp(low, high)
        };
        let first = if start >= 0 { low } else { cross(x) };
        let last = if end <= UNIT { high } else { cross(x + UNIT) };
        (first - low) * DOUBLE_UNIT + (last - first) * (DOUBLE_UNIT - start.max(0) - end.min(UNIT))
    }
}

pub(super) fn mask(points: &[Vector]) -> Option<SwashImage> {
    let corners: [Vector; 4] = points.try_into().ok()?;
    if !points
        .iter()
        .all(|p| p.x.abs() < 1_000_000. && p.y.abs() < 1_000_000.)
    {
        return None;
    }
    let fixed = |v: f32| (v * 256.).round() as i64;
    let mut corners = corners.map(|p| (fixed(p.x), fixed(p.y)));
    let first = corners
        .iter()
        .enumerate()
        .min_by_key(|(_, (x, y))| (*y, *x))?
        .0;
    corners.rotate_left(first);
    if corners[1].1 != corners[0].1 {
        corners.swap(1, 3);
    }
    let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = corners;
    if y0 != y1 || y2 != y3 || y2 <= y0 || x0 >= x1 || x2 <= x3 || x3 <= x0 || x2 <= x1 {
        return None;
    }
    let left = x0.div_euclid(UNIT);
    let right = (x2 + UNIT - 1).div_euclid(UNIT);
    let bottom = y0.div_euclid(UNIT);
    let top = (y2 + UNIT - 1).div_euclid(UNIT);
    let width = right - left;
    let height = top - bottom;
    if width.max(height) > 8192 || width * height > 16_777_216 {
        return None;
    }
    let begin = Edge {
        x0,
        y0,
        dx: x3 - x0,
        dy: y2 - y0,
    };
    let end = Edge {
        x0: x1,
        y0,
        dx: x2 - x1,
        dy: y2 - y0,
    };
    let mut data = Vec::with_capacity((width * height) as usize);
    for row in (bottom..top).rev() {
        let low = y0.max(row * UNIT);
        let high = y2.min((row + 1) * UNIT);
        for col in left..right {
            let x = col * UNIT;
            let area = begin.area(x, low, high) - end.area(x, low, high);
            // The last covered subpixel has index 255 for a full pixel.
            data.push(((area - 1) / DOUBLE_UNIT).clamp(0, 255) as u8);
        }
    }
    Some(SwashImage {
        data,
        placement: Placement {
            left: left as i32,
            top: top as i32,
            width: width as u32,
            height: height as u32,
        },
        source: Source::Outline,
        content: Content::Mask,
    })
}
