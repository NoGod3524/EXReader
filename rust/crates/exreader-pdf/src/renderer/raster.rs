// SPDX-License-Identifier: MIT

//! Scanline and analytic coverage for filled and stroked paths.
//!
//! Ordinary fills, strokes, clips, and large glyph outlines flatten curves in
//! device space and integrate continuous horizontal spans across four vertical
//! subpixel rows (`+0.125`, `+0.375`, `+0.625`, `+0.875`). Axis-aligned single
//! (or repeated identical) rectangles compute exact pixel overlap areas. Small
//! upright embedded masks use signed cell areas. Other small glyphs use
//! denser span sampling. Both methods keep the same phase across tile boundaries.

use std::collections::VecDeque;

use exreader_core::error::{Error, Limits, Result};
use hayro_interpret::kurbo::{
    self, Affine, BezPath, Cap, Join, PathEl, Point, Shape, Stroke, StrokeOpts,
};

use super::surface::{Bounds, PdfFillRule, PdfLineCap, PdfLineJoin, PdfPathStroke, PdfPathStyle};

/// Maximum control-point distance to the chord for ordinary device paths.
const FLATTEN_TOLERANCE: f64 = 0.125;
/// Flattening tolerance in device pixels for curved stroke outlines.
const STROKE_FLATTEN_TOLERANCE: f64 = 0.02;
/// Centreline curves have already been subdivided. The stroker also
/// uses this tolerance to omit shallow joins; preserving their normals
/// keeps both sides of long, nearly horizontal segments parallel.
const JOIN_TOLERANCE: f64 = 1.0e-6;
/// Maximum De Casteljau curve subdivision depth.
const MAX_CURVE_DEPTH: u32 = 32;

#[derive(Clone, Copy)]
struct RawEdge {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

#[derive(Clone, Copy)]
struct ScanEdge {
    x0: f64,
    y0: f64,
    dx: f64,
    dy: f64,
    min_y: f64,
    max_y: f64,
    winding: i32,
}

/// Squared distance from `p` to the finite segment `start -> start + (dx, dy)`.
#[inline]
fn distance_squared(p: Point, start: Point, dx: f64, dy: f64, denom: f64) -> f64 {
    let t = if denom == 0.0 {
        0.0
    } else {
        ((p.x - start.x) * dx + (p.y - start.y) * dy) / denom
    };
    let t = t.clamp(0.0, 1.0);
    let ex = p.x - (start.x + t * dx);
    let ey = p.y - (start.y + t * dy);
    ex * ex + ey * ey
}

#[inline]
fn midpoint(a: Point, b: Point) -> Point {
    Point::new(a.x.midpoint(b.x), a.y.midpoint(b.y))
}

#[derive(Clone, Copy)]
enum Flatness {
    Chord(f64),
    Stroke,
    Glyph,
    TrueType,
    Type1C,
}

/// Subdivide in the coordinate system in which flatness is measured.
/// Fill consumers close every contour. A stroke retains open ends and the
/// original subpath boundaries, so dash phase and caps remain independent.
fn flatten(
    path: &BezPath,
    affine: Affine,
    flatness: Flatness,
    mut emit: impl FnMut(PathEl),
) -> Result<()> {
    if path.elements().len() > Limits::MAX_ITEMS {
        return Err(Error::limit("Path segment budget exceeded"));
    }
    if !affine.is_finite() || !path.is_finite() {
        return Err(Error::argument("Invalid path coordinate"));
    }
    let tolerance = match flatness {
        Flatness::Chord(tolerance) => tolerance,
        Flatness::Stroke => STROKE_FLATTEN_TOLERANCE,
        Flatness::Glyph | Flatness::TrueType | Flatness::Type1C => 1.0 / 64.0,
    };
    let limit = tolerance * tolerance;
    // The outline and its pen are quantized separately. Rounding their
    // sum instead causes the same glyph to change between placements.
    let [xx, xy, yx, yy, tx, ty] = affine.as_coeffs();
    // Resolve the vertical phase around the nearest baseline, so exact
    // half-subpixel ties stay unchanged when an integer tile shift moves
    // the pen across zero.
    let [pen_x, pen_y] = glyph_pen(tx, ty);
    let project = |point: Point| match flatness {
        Flatness::Chord(_) | Flatness::Stroke => affine * point,
        Flatness::Glyph | Flatness::TrueType | Flatness::Type1C => {
            let x = xx * point.x + yx * point.y;
            let y = xy * point.x + yy * point.y;
            Point::new(
                ((x * 64.0).round() + pen_x) / 64.0,
                ((y * 64.0).round() + pen_y) / 64.0,
            )
        }
    };
    let mut start = Point::ZERO;
    let mut last = Point::ZERO;
    let mut remaining = Limits::MAX_ITEMS;
    let mut output = |el| -> Result<()> {
        if remaining == 0 {
            return Err(Error::limit("Flattened path segment budget exceeded"));
        }
        if let PathEl::MoveTo(p) | PathEl::LineTo(p) = el
            && !p.is_finite()
        {
            return Err(Error::argument("Invalid path coordinate"));
        }
        remaining -= 1;
        emit(el);
        Ok(())
    };

    let mut stack: Vec<(Point, Point, Point, u32)> = Vec::new();
    for &el in path.elements() {
        match el {
            PathEl::MoveTo(p) => {
                start = project(p);
                last = start;
                output(PathEl::MoveTo(start))?;
            }
            PathEl::LineTo(p) => {
                last = project(p);
                output(PathEl::LineTo(last))?;
            }
            PathEl::QuadTo(q, p) => {
                let mut cur = last;
                let mut b = project(q);
                let mut end = project(p);
                if !(b.is_finite() && end.is_finite()) {
                    return Err(Error::argument("Invalid path coordinate"));
                }
                let mut depth = 0u32;
                stack.clear();
                loop {
                    let dx = end.x - cur.x;
                    let dy = end.y - cur.y;
                    let denom = dx * dx + dy * dy;
                    let flat = match flatness {
                        Flatness::Chord(_) | Flatness::Stroke => {
                            distance_squared(b, cur, dx, dy, denom) <= limit
                        }
                        Flatness::TrueType => {
                            // Each subdivision shifts the 24.8 second
                            // difference right by two. Discard the fractional
                            // part for the stop test, but retain it in the
                            // controls when evaluating the chord endpoints.
                            let delta = b - midpoint(cur, end);
                            (delta.x.abs().max(delta.y.abs()) * 512.).floor() <= 64.
                        }
                        Flatness::Glyph | Flatness::Type1C => {
                            // A quadratic deviates from its chord midpoint by
                            // half the control point's displacement at t=1/2.
                            let delta = b - midpoint(cur, end);
                            delta.x.abs().max(delta.y.abs()) <= 0.125
                        }
                    };
                    if flat {
                        output(PathEl::LineTo(end))?;
                        cur = end;
                        if let Some((nb, _, nend, ndepth)) = stack.pop() {
                            b = nb;
                            end = nend;
                            depth = ndepth;
                        } else {
                            break;
                        }
                    } else {
                        if depth == MAX_CURVE_DEPTH {
                            return Err(Error::limit("Curve subdivision depth exceeded"));
                        }
                        let a = midpoint(cur, b);
                        let rb = midpoint(b, end);
                        let mid = midpoint(a, rb);
                        depth += 1;
                        stack.push((rb, end, end, depth));
                        b = a;
                        end = mid;
                    }
                }
                last = cur;
            }
            PathEl::CurveTo(first, second, target) => {
                let mut cur = last;
                let mut b = project(first);
                let mut c = project(second);
                let mut end = project(target);
                if !(b.is_finite() && c.is_finite() && end.is_finite()) {
                    return Err(Error::argument("Invalid path coordinate"));
                }
                let mut depth = 0u32;
                stack.clear();
                loop {
                    let dx = end.x - cur.x;
                    let dy = end.y - cur.y;
                    let denom = dx * dx + dy * dy;
                    // For a cubic glyph compare each control with its
                    // corresponding third of the chord, in both axes. A
                    // perpendicular-only error misses cusps and backtracking.
                    let flat = if matches!(flatness, Flatness::Type1C) {
                        let near_chord = |offset: kurbo::Vec2| {
                            let e = 3. * offset - (end - cur);
                            e.x.abs().max(e.y.abs()) <= 0.5
                        };
                        near_chord(b - cur) && near_chord(end - c)
                    } else if depth == 0 && matches!(flatness, Flatness::Stroke) {
                        // The centreline has already been flattened. Cubics
                        // here are round joins and caps, whose native fan
                        // always includes the bisector, even for shallow turns.
                        false
                    } else {
                        distance_squared(b, cur, dx, dy, denom) <= limit
                            && distance_squared(c, cur, dx, dy, denom) <= limit
                    };
                    if flat {
                        output(PathEl::LineTo(end))?;
                        cur = end;
                        if let Some((nb, nc, nend, ndepth)) = stack.pop() {
                            b = nb;
                            c = nc;
                            end = nend;
                            depth = ndepth;
                        } else {
                            break;
                        }
                    } else {
                        if depth == MAX_CURVE_DEPTH {
                            return Err(Error::limit("Curve subdivision depth exceeded"));
                        }
                        let left_first = midpoint(cur, b);
                        let centre = midpoint(b, c);
                        let right_second = midpoint(c, end);
                        let right_first = midpoint(centre, right_second);
                        let left_second = midpoint(left_first, centre);
                        let split = midpoint(left_second, right_first);
                        depth += 1;
                        // Keep the full de Casteljau calculation above exact.
                        // Quantize each new child point only once, in 24.8
                        // units, with y negated for the canvas axis.
                        let child = |p: Point| {
                            if matches!(flatness, Flatness::Type1C) {
                                Point::new((p.x * 256.).floor() / 256., (p.y * 256.).ceil() / 256.)
                            } else {
                                p
                            }
                        };
                        stack.push((child(right_first), child(right_second), end, depth));
                        b = child(left_first);
                        c = child(left_second);
                        end = child(split);
                    }
                }
                last = cur;
            }
            PathEl::ClosePath => {
                output(PathEl::ClosePath)?;
                last = start;
            }
        }
    }
    Ok(())
}

fn flatten_edges(path: &BezPath, affine: Affine, flatness: Flatness) -> Result<Vec<RawEdge>> {
    let mut edges = Vec::with_capacity(path.elements().len().min(Limits::MAX_ITEMS));
    let mut start = Point::ZERO;
    let mut last = Point::ZERO;
    let mut line = |a: Point, b: Point| {
        if a != b {
            edges.push(RawEdge {
                x0: a.x,
                y0: a.y,
                x1: b.x,
                y1: b.y,
            });
        }
    };
    flatten(path, affine, flatness, |el| match el {
        PathEl::MoveTo(p) => {
            line(last, start);
            start = p;
            last = p;
        }
        PathEl::LineTo(p) => {
            line(last, p);
            last = p;
        }
        PathEl::ClosePath => {
            line(last, start);
            last = start;
        }
        PathEl::QuadTo(..) | PathEl::CurveTo(..) => unreachable!(),
    })?;
    line(last, start);
    Ok(edges)
}

/// Check if four consecutive edges trace the exact axis-aligned box
/// `[left, top, right, bottom]` within transform roundoff tolerance.
fn is_axis_rectangle(edges: &[RawEdge; 4], left: f64, top: f64, right: f64, bottom: f64) -> bool {
    let scale = left.abs().max(right.abs()).max(top.abs()).max(bottom.abs());
    let eps = (1e-9 * scale.max(1.0)).min(1e-6);
    let mut sides = 0u8;
    let mut first_vertical = false;
    let mut prev_vertical = false;
    for i in 0..4 {
        let edge = edges[i];
        let next = edges[(i + 1) % 4];
        if (edge.x1 - next.x0).abs() > eps || (edge.y1 - next.y0).abs() > eps {
            return false;
        }
        let side = if (edge.x0 - edge.x1).abs() <= eps
            && (((edge.y0 - top).abs() <= eps && (edge.y1 - bottom).abs() <= eps)
                || ((edge.y0 - bottom).abs() <= eps && (edge.y1 - top).abs() <= eps))
        {
            if (edge.x0 - left).abs() <= eps {
                1u8
            } else if (edge.x0 - right).abs() <= eps {
                2u8
            } else {
                0u8
            }
        } else if (edge.y0 - edge.y1).abs() <= eps
            && (((edge.x0 - left).abs() <= eps && (edge.x1 - right).abs() <= eps)
                || ((edge.x0 - right).abs() <= eps && (edge.x1 - left).abs() <= eps))
        {
            if (edge.y0 - top).abs() <= eps {
                4u8
            } else if (edge.y0 - bottom).abs() <= eps {
                8u8
            } else {
                0u8
            }
        } else {
            0u8
        };
        if side == 0 || (sides & side) != 0 {
            return false;
        }
        let vertical = side <= 2;
        if i > 0 && vertical == prev_vertical {
            return false;
        }
        if i == 0 {
            first_vertical = vertical;
        }
        prev_vertical = vertical;
        sides |= side;
    }
    sides == 15 && first_vertical != prev_vertical
}

/// Identical rectangles have the same fractional edges regardless of
/// contour count. Resolve winding before applying the area shortcut.
fn repeated_rectangle(region: Bounds, edges: &[RawEdge], rule: PdfFillRule) -> Option<Vec<u8>> {
    let (quads, rest) = edges.as_chunks::<4>();
    if quads.is_empty() || !rest.is_empty() {
        return None;
    }
    let mut left = f64::INFINITY;
    let mut top = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for e in edges {
        left = left.min(e.x0).min(e.x1);
        right = right.max(e.x0).max(e.x1);
        top = top.min(e.y0).min(e.y1);
        bottom = bottom.max(e.y0).max(e.y1);
    }
    if !(left < right && top < bottom) {
        return Some(vec![0; region.area()]);
    }
    let mut winding = 0i32;
    for quad in quads {
        if !is_axis_rectangle(quad, left, top, right, bottom) {
            return None;
        }
        let a = quad[0];
        let b = quad[1];
        let cross = (a.x1 - a.x0) * (b.y1 - b.y0) - (a.y1 - a.y0) * (b.x1 - b.x0);
        winding += if cross > 0.0 { 1 } else { -1 };
    }
    let filled = match rule {
        PdfFillRule::NonZero => winding != 0,
        PdfFillRule::EvenOdd => !quads.len().is_multiple_of(2),
    };
    Some(if filled {
        rect_area_mask(region, [left, top, right, bottom])
    } else {
        vec![0; region.area()]
    })
}

/// Exact pixel overlap coverage for an axis-aligned rectangle `[l, t, r, b]`.
fn rect_area_mask(region: Bounds, [left, top, right, bottom]: [f64; 4]) -> Vec<u8> {
    let width = region.width() as usize;
    let mut out = vec![0u8; region.area()];
    let rx0 = f64::from(region.left());
    let ry0 = f64::from(region.top());
    let rx1 = rx0 + f64::from(region.width());
    let ry1 = ry0 + f64::from(region.height());
    let x_start = left.floor().max(rx0).min(rx1) as u32;
    let x_end = right.ceil().max(rx0).min(rx1) as u32;
    let y_start = top.floor().max(ry0).min(ry1) as u32;
    let y_end = bottom.ceil().max(ry0).min(ry1) as u32;
    if x_start >= x_end || y_start >= y_end {
        return out;
    }
    for y in y_start..y_end {
        let yf = f64::from(y);
        let h = (bottom.min(yf + 1.0) - top.max(yf)).max(0.0);
        let row_off = (y - region.top()) as usize * width;
        for x in x_start..x_end {
            let xf = f64::from(x);
            let w = (right.min(xf + 1.0) - left.max(xf)).max(0.0);
            out[row_off + (x - region.left()) as usize] = (w * h * 255.0 + 0.5).min(255.0) as u8;
        }
    }
    out
}

/// Path coverage for `region`, one byte per pixel.
pub(super) fn fill(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    fill_with(
        region,
        path,
        matrix,
        rule,
        Flatness::Chord(FLATTEN_TOLERANCE),
        true,
    )
}

/// Coverage for a stroked outline: preserves exact rectangle areas for single
/// axis-aligned segments while flattening curved stroke offsets accurately.
pub(super) fn fill_stroke(region: Bounds, path: &BezPath, rule: PdfFillRule) -> Result<Vec<u8>> {
    fill_with(
        region,
        path,
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        rule,
        Flatness::Stroke,
        true,
    )
}

/// A translated copy of a stroke must retain the same coverage even when
/// subtracting an integer pixel boundary would change a half-byte tie.
/// Keep the original control points for comparison, never snapped points.
struct StrokeKey {
    line: PdfPathStroke,
    pen: [f64; 4],
    size: [u32; 2],
    path: BezPath,
}

impl StrokeKey {
    fn matches(&self, other: &Self) -> bool {
        let close = |a: Point, b: Point| (a.x - b.x).abs().max((a.y - b.y).abs()) <= 1e-9;
        self.line == other.line
            && self.pen.map(f64::to_bits) == other.pen.map(f64::to_bits)
            && self.size == other.size
            && self.path.elements().len() == other.path.elements().len()
            && self
                .path
                .elements()
                .iter()
                .zip(other.path.elements())
                .all(|(&a, &b)| {
                    use PathEl::{ClosePath, CurveTo, LineTo, MoveTo, QuadTo};
                    match (a, b) {
                        (MoveTo(p), MoveTo(q)) | (LineTo(p), LineTo(q)) => close(p, q),
                        (QuadTo(c1, p), QuadTo(c2, q)) => close(c1, c2) && close(p, q),
                        (CurveTo(a1, a2, p), CurveTo(b1, b2, q)) => {
                            close(a1, b1) && close(a2, b2) && close(p, q)
                        }
                        (ClosePath, ClosePath) => true,
                        _ => false,
                    }
                })
    }
}

/// The native canvas starts retaining masks on the second occurrence.
/// Both lists are page-local and independent of color and clipping.
#[derive(Default)]
pub(super) struct StrokeMasks {
    seen: VecDeque<StrokeKey>,
    cached: VecDeque<(StrokeKey, Vec<u8>)>,
}

impl StrokeMasks {
    pub(super) fn coverage(
        &mut self,
        region: Bounds,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        outline: &BezPath,
    ) -> Result<Vec<u8>> {
        let render = || fill_stroke(region, outline, PdfFillRule::NonZero);
        if !(2..=64).contains(&path.elements().len())
            || region.area() > 128 * 1024
            || !style.dashes.is_empty()
            || style.dash_phase != 0.
            || style.line.width == 0.
        {
            return render();
        }
        let x = f64::from(region.left());
        let y = f64::from(region.top());
        let bounds = outline.control_box();
        if bounds.x0 < x
            || bounds.y0 < y
            || bounds.x1 > x + f64::from(region.width())
            || bounds.y1 > y + f64::from(region.height())
        {
            return render();
        }
        let [xx, xy, yx, yy, ..] = style.stroke_matrix.unwrap_or(matrix);
        let key = StrokeKey {
            line: style.line,
            pen: [xx, xy, yx, yy],
            size: [region.width(), region.height()],
            path: Affine::translate((-x, -y)) * (Affine::new(matrix) * path),
        };
        if let Some(i) = self.cached.iter().position(|(k, _)| k.matches(&key)) {
            self.cached.make_contiguous()[..=i].rotate_right(1);
            return Ok(self.cached[0].1.clone());
        }
        let mask = render()?;
        if self.seen.iter().any(|k| k.matches(&key)) {
            while self.cached.len() >= 8
                || self.cached.iter().map(|(_, v)| v.len()).sum::<usize>() + mask.len() > 512 * 1024
            {
                self.cached.pop_back();
            }
            self.cached.push_front((key, mask.clone()));
        } else {
            if self.seen.len() == 32 {
                self.seen.pop_back();
            }
            self.seen.push_front(key);
        }
        Ok(mask)
    }
}

/// Four-subrow scanline coverage for large or rotated embedded glyph outlines.
pub(super) fn fill_glyph_outline(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    fill_with(
        region,
        path,
        matrix,
        rule,
        Flatness::Chord(FLATTEN_TOLERANCE),
        false,
    )
}

fn fill_with(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
    flatness: Flatness,
    allow_rect_shortcut: bool,
) -> Result<Vec<u8>> {
    if region.area() == 0 {
        return Ok(Vec::new());
    }
    if path.elements().is_empty() {
        return Ok(vec![0; region.area()]);
    }
    if path.elements().len() > Limits::MAX_ITEMS {
        return Err(Error::limit("Path segment budget exceeded"));
    }
    let affine = Affine::new(matrix);
    if !affine.is_finite() || !path.is_finite() {
        return Err(Error::argument("Invalid path coordinate"));
    }
    if allow_rect_shortcut && let Some(rect) = super::surface::ClipRect::from_path(path, matrix) {
        return Ok(rect.area_mask(region));
    }
    let raw_edges = flatten_edges(path, affine, flatness)?;
    if raw_edges.is_empty() {
        return Ok(vec![0; region.area()]);
    }
    if allow_rect_shortcut && let Some(mask) = repeated_rectangle(region, &raw_edges, rule) {
        return Ok(mask);
    }
    Ok(scanlines(region, &raw_edges, rule, 4))
}

// Small upright embedded masks use signed double areas on a 24.8 grid.
// An edge contributes a trapezoid to the current pixel and its full signed
// height to every pixel to the right. Store the two deltas, then integrate
// each row once. This avoids sorting intersections for every subpixel row.
fn glyph_area(region: Bounds, edges: &[RawEdge], rule: PdfFillRule) -> Vec<u8> {
    // Select by the original edges, never by the clipped tile size. A
    // small mask extends at most 256 px either side of its origin. The
    // span converter handles longer edges and parity fills.
    if !matches!(rule, PdfFillRule::NonZero)
        || edges.iter().any(|e| {
            (e.x1 - e.x0).abs() > 512.
                || (e.y1 - e.y0).abs() > 512.
                || [e.x0, e.x1, e.y0, e.y1]
                    .iter()
                    .any(|v| v.abs() > Limits::MAX_COORD)
        })
    {
        return scanlines(region, edges, rule, 64);
    }
    let width = region.width() as usize;
    let mut out = vec![0u8; region.area()];
    // Bound scratch storage independently of height, including compound
    // paths whose stroke covers a much larger region than their fill.
    let strip = (16_384 / width).max(1) * width;
    let mut cells = vec![0i64; strip.min(out.len())];
    for (index, chunk) in out.chunks_mut(strip).enumerate() {
        let top = i64::from(region.top()) + i64::from((index * strip / width) as u32);
        let accum = &mut cells[..chunk.len()];
        accum.fill(0);
        for edge in edges {
            accumulate_edge(accum, region.width(), i64::from(region.left()), top, edge);
        }
        for (row, pixels) in accum.chunks_exact(width).zip(chunk.chunks_exact_mut(width)) {
            let mut area = 0i64;
            for (&change, pixel) in row.iter().zip(pixels) {
                area += change;
                // Shift before folding the sign. Opposite orientations
                // own opposite sides of an exact 1/256 coverage boundary.
                let coverage = area >> 9;
                let magnitude = if coverage < 0 { !coverage } else { coverage };
                *pixel = magnitude.min(255) as u8;
            }
        }
    }
    out
}

fn accumulate_edge(cells: &mut [i64], width: u32, x_origin: i64, y_origin: i64, edge: &RawEdge) {
    const UNIT: i64 = 256;
    let ix = |x: f64| (x * 256.).floor() as i64 - x_origin * UNIT;
    // Work upward in font coordinates, converting back to rows on write.
    let iy = |y: f64| y_origin * UNIT - (y * 256.).ceil() as i64;
    let (x0, x1, y0, y1) = (ix(edge.x0), ix(edge.x1), iy(edge.y0), iy(edge.y1));
    let (dx, dy) = (x1 - x0, y1 - y0);
    let height = i64::from((cells.len() / width as usize) as u32);
    let width = i64::from(width);
    if dy == 0 || y0.min(y1) >= 0 || y0.max(y1) <= -height * UNIT || x0.min(x1) >= width * UNIT {
        return;
    }
    let mut add = |u: i64, v: i64, rise: i64, sum: i64| {
        let row = -1 - v;
        if !(0..height).contains(&row) || u >= width {
            return;
        }
        let base = (row * width) as usize;
        if u < 0 {
            // A fragment left of the tile still changes the entering winding.
            cells[base] += rise * 2 * UNIT;
        } else {
            let i = base + u as usize;
            cells[i] += rise * (2 * UNIT - sum);
            if u + 1 < width {
                cells[i + 1] += rise * sum;
            }
        }
    };

    // Walk through grid boundaries in order along the original chord.
    // Reinterpolating after clipping to a row would round twice. The
    // reciprocal below puts an exact nonzero grid hit on the lower side
    // of the boundary, as in the native smooth rasterizer.
    let (mut u, mut v) = (x0 >> 8, y0 >> 8);
    let (end_u, end_v) = (x1 >> 8, y1 >> 8);
    let (mut x, mut y) = (x0 & 255, y0 & 255);
    let exit_x = if dx > 0 { UNIT } else { 0 };
    let exit_y = if dy > 0 { UNIT } else { 0 };
    let (ax, ay) = (dx.abs(), dy.abs());
    let mut delta = ay * (exit_x - x).abs() - ax * (exit_y - y).abs();
    let inv_x = i64::from(u32::MAX) / ax.max(1);
    let inv_y = i64::from(u32::MAX) / ay;
    while u != end_u || v != end_v {
        let cross_x = delta < 0 || (delta == 0 && (dx > 0 || dy < 0));
        if v == end_v || (u != end_u && cross_x) {
            let numerator = if dy > 0 { ax * UNIT + delta } else { -delta };
            let next = (numerator * inv_x) >> 32;
            add(u, v, next - y, x + exit_x);
            u += dx.signum();
            x = UNIT - exit_x;
            y = next;
            delta += ay * UNIT;
        } else {
            let numerator = if dx > 0 { ay * UNIT - delta } else { delta };
            let next = if dx == 0 {
                x
            } else {
                (numerator * inv_y) >> 32
            };
            add(u, v, exit_y - y, x + next);
            v += dy.signum();
            x = next;
            y = UNIT - exit_y;
            delta -= ax * UNIT;
        }
    }
    add(u, v, (y1 & 255) - y, x + (x1 & 255));
}

/// Integrate horizontal spans at vertical sample centres. Edges include
/// their low endpoint and exclude their high endpoint. This treats shared
/// vertices consistently regardless of the clipping boundary.
fn scanlines(region: Bounds, raw_edges: &[RawEdge], rule: PdfFillRule, lines: u32) -> Vec<u8> {
    let step = 1.0 / f64::from(lines);
    let width = region.width() as usize;
    let height = region.height() as usize;
    let mut out = vec![0u8; width * height];
    let x_origin = f64::from(region.left());
    let x_end = x_origin + f64::from(region.width());
    let y_origin = f64::from(region.top());
    let y_end = y_origin + f64::from(region.height());

    let mut edges = Vec::with_capacity(raw_edges.len());
    for e in raw_edges {
        if (e.y0 - e.y1) == 0.0 {
            continue;
        }
        let (min_y, max_y, winding) = if e.y0 < e.y1 {
            (e.y0, e.y1, 1)
        } else {
            (e.y1, e.y0, -1)
        };
        if max_y <= y_origin || min_y >= y_end {
            continue;
        }
        edges.push(ScanEdge {
            x0: e.x0,
            y0: e.y0,
            dx: e.x1 - e.x0,
            dy: e.y1 - e.y0,
            min_y,
            max_y,
            winding,
        });
    }
    if edges.is_empty() {
        return out;
    }
    edges.sort_unstable_by(|a, b| a.min_y.total_cmp(&b.min_y));

    let mut next = 0usize;
    let mut active: Vec<usize> = Vec::new();
    let mut crossings: Vec<(f64, i32)> = Vec::new();
    let mut row_cov = vec![0.0f32; width];

    for y in 0..height {
        let y_abs = y_origin + y as f64;
        let row_end = y_abs + 1.0;
        let drop_y = y_abs + 0.5 * step;
        active.retain(|&i| edges[i].max_y > drop_y);
        while next < edges.len() && edges[next].min_y < row_end {
            if edges[next].max_y > drop_y {
                active.push(next);
            }
            next += 1;
        }
        if active.is_empty() {
            continue;
        }
        let mut touched = false;
        for sample in 0..lines {
            let scan = y_abs + (f64::from(sample) + 0.5) * step;
            crossings.clear();
            for &i in &active {
                let e = &edges[i];
                if scan >= e.min_y && scan < e.max_y {
                    let cx = if e.dx == 0.0 {
                        e.x0
                    } else {
                        e.x0 + (scan - e.y0) / e.dy * e.dx
                    };
                    crossings.push((cx, e.winding));
                }
            }
            if crossings.len() < 2 {
                continue;
            }
            crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut at = 0usize;
            let mut prev_x = 0.0f64;
            let mut winding = 0i32;
            while at < crossings.len() {
                let cur_x = crossings[at].0;
                let inside = match rule {
                    PdfFillRule::NonZero => winding != 0,
                    PdfFillRule::EvenOdd => (winding & 1) != 0,
                };
                if inside {
                    let l = prev_x.max(x_origin);
                    let r = cur_x.min(x_end);
                    if r > l {
                        if !touched {
                            row_cov.fill(0.0);
                            touched = true;
                        }
                        let lx = l - x_origin;
                        let rx = r - x_origin;
                        let first = lx.floor() as usize;
                        let last = rx.ceil() as usize - 1;
                        if first == last {
                            row_cov[first] += (r - l) as f32;
                        } else {
                            row_cov[first] += (x_origin + (first + 1) as f64 - l) as f32;
                            for c in &mut row_cov[first + 1..last] {
                                *c += 1.0;
                            }
                            row_cov[last] += (r - (x_origin + last as f64)) as f32;
                        }
                    }
                }
                let mut delta = 0i32;
                while at < crossings.len() && crossings[at].0.total_cmp(&cur_x).is_eq() {
                    delta += match rule {
                        PdfFillRule::NonZero => crossings[at].1,
                        PdfFillRule::EvenOdd => 1,
                    };
                    at += 1;
                }
                winding = match rule {
                    PdfFillRule::NonZero => winding + delta,
                    PdfFillRule::EvenOdd => (winding + delta) & 1,
                };
                prev_x = cur_x;
            }
        }
        if touched {
            let row_out = &mut out[y * width..(y + 1) * width];
            for (dst, &cov) in row_out.iter_mut().zip(&row_cov) {
                if cov > 0.0 {
                    *dst = (f64::from(cov * 255.0) * step).round() as u8;
                }
            }
        }
    }
    out
}

/// The scan converter rounds the outline and pen separately. Use the same
/// fractional pen for the cache and for rasterization, even below zero.
fn glyph_pen(tx: f64, ty: f64) -> [f64; 2] {
    let baseline = (ty + 0.5).floor();
    [
        (tx * 64.0 + 0.5).floor(),
        baseline * 64.0 - ((baseline - ty) * 64.0).round(),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum GlyphKind {
    TrueType,
    Type1C,
    Overlapping,
    Smooth,
}

#[derive(PartialEq, Eq, Hash)]
struct GlyphKey {
    kind: GlyphKind,
    scale: [u64; 2],
    pen: [u64; 2],
    size: [u32; 2],
    count: usize,
    sample: [u64; 2],
}

struct GlyphMask {
    path: Box<[PathEl]>,
    coverage: Vec<u8>,
}

/// Raw coverage only. Color, transfer curves, clipping and compositing
/// are applied independently at each placement on the canvas.
#[derive(Default)]
pub(super) struct GlyphMasks(std::collections::HashMap<GlyphKey, GlyphMask>);

impl GlyphMasks {
    pub(super) fn coverage(
        &mut self,
        kind: GlyphKind,
        region: Bounds,
        path: &BezPath,
        matrix: [f64; 6],
        rule: PdfFillRule,
    ) -> Result<Vec<u8>> {
        let render = || match kind {
            GlyphKind::TrueType => truetype_fill(region, path, matrix, rule),
            GlyphKind::Type1C => type1c_fill(region, path, matrix, rule),
            GlyphKind::Overlapping => overlapping_fill(region, path, matrix, rule),
            GlyphKind::Smooth => smooth_fill(region, path, matrix, rule),
        };
        let [xx, xy, yx, yy, tx, ty] = matrix;
        let elements = path.elements();
        if rule != PdfFillRule::NonZero
            || xy != 0.
            || yx != 0.
            || !(2..=96).contains(&elements.len())
            || region.area() > 1024
            || !matrix.iter().all(|v| v.is_finite())
        {
            return render();
        }
        // Measuring the pen from the clipped region also distinguishes
        // equally sized left and right fragments of the same glyph.
        let [x, y] = glyph_pen(tx, ty);
        let sample = elements[elements.len() / 2].end_point().unwrap_or_default();
        let key = GlyphKey {
            kind,
            scale: [xx.to_bits(), yy.to_bits()],
            pen: [
                (x - 64. * f64::from(region.left())).to_bits(),
                (y - 64. * f64::from(region.top())).to_bits(),
            ],
            size: [region.width(), region.height()],
            count: elements.len(),
            sample: [sample.x.to_bits(), sample.y.to_bits()],
        };
        // The sample only selects a bucket. Compare the actual outline:
        // two fonts can use the same glyph id for different ink.
        if let Some(mask) = self.0.get(&key)
            && &*mask.path == elements
        {
            return Ok(mask.coverage.clone());
        }
        let coverage = render()?;
        // At most 512 small masks and 49,152 path elements per canvas.
        if self.0.len() < 512 {
            self.0.insert(
                key,
                GlyphMask {
                    path: elements.into(),
                    coverage: coverage.clone(),
                },
            );
        }
        Ok(coverage)
    }
}

/// Smooth glyph masks resolve fractional positions on a 1/64-pixel grid.
/// Never pick the sampling density from a clipped glyph's height.
pub(super) fn smooth_fill(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    if region.area() == 0 {
        return Ok(Vec::new());
    }
    let edges = flatten_edges(path, Affine::new(matrix), Flatness::Glyph)?;
    Ok(scanlines(region, &edges, rule, 64))
}

/// Embedded Type1C masks use a cubic control-polygon flatness bound.
pub(super) fn type1c_fill(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    if region.area() == 0 {
        return Ok(Vec::new());
    }
    let edges = flatten_edges(path, Affine::new(matrix), Flatness::Type1C)?;
    // Standalone rectangular marks use exact geometric overlap, as in
    // ordinary paths. Only the glyph integral has orientation-dependent ties.
    if let Some(mask) = repeated_rectangle(region, &edges, rule) {
        return Ok(mask);
    }
    Ok(glyph_area(region, &edges, rule))
}

/// TrueType masks use quadratic subdivision and the same cell integral
/// as a Type 1 mask. A stem on an exact coverage tie retains its winding.
pub(super) fn truetype_fill(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    if region.area() == 0 {
        return Ok(Vec::new());
    }
    let edges = flatten_edges(path, Affine::new(matrix), Flatness::TrueType)?;
    Ok(glyph_area(region, &edges, rule))
}

/// Overlapping contours must saturate locally before their areas are
/// combined. Sample the mask at 4x in each direction, rounding each
/// contribution to a sixteenth and clamping the sum to a byte.
pub(super) fn overlapping_fill(
    region: Bounds,
    path: &BezPath,
    mut matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    // Keep allocation independent of the viewport for arbitrary device
    // callers. Native embedded mask coordinates are bounded to ±256 px.
    if region.area() == 0 {
        return Ok(Vec::new());
    }
    if region.width() > 514 || region.height() > 514 {
        return smooth_fill(region, path, matrix, rule);
    }
    let [x, y] = glyph_pen(matrix[4], matrix[5]);
    matrix[4] = x / 64. - f64::from(region.left());
    matrix[5] = y / 64. - f64::from(region.top());
    let high = Bounds::full(region.width() * 4, region.height() * 4);
    let samples = truetype_fill(high, path, matrix.map(|v| v * 4.), rule)?;
    let mut output = vec![0u8; region.area()];
    let width = region.width() as usize;
    for (y, row) in samples.chunks_exact(width * 4).enumerate() {
        for (x, group) in row.as_chunks::<4>().0.iter().enumerate() {
            let pixel = &mut output[y / 4 * width + x];
            for &value in group {
                *pixel = pixel.saturating_add(((u16::from(value) + 8) >> 4) as u8);
            }
        }
    }
    Ok(output)
}

/// Keep the segment and join boundaries when summing scanline coverage.
/// A merged outline can round an exact half-covered pixel the other way.
fn miter_outline(local: &BezPath, pen: Affine, line: PdfPathStroke) -> Result<BezPath> {
    let mut stroke =
        exreader_core::stroke::MiterStroke::new(pen.as_coeffs(), line.width, line.miter_limit)?;
    let mut result = BezPath::new();
    let mut polygon = |points: &[[f64; 2]]| {
        result.move_to((points[0][0], points[0][1]));
        for &[x, y] in &points[1..] {
            result.line_to((x, y));
        }
        result.close_path();
    };
    let mut start = [0.; 2];
    let mut last = start;
    for &el in local.elements() {
        match el {
            PathEl::MoveTo(p) => {
                stroke.end_open();
                start = [p.x, p.y];
                last = start;
            }
            PathEl::LineTo(p) => {
                let next = [p.x, p.y];
                stroke.edge(last, next, &mut polygon)?;
                last = next;
            }
            PathEl::ClosePath => {
                stroke.edge(last, start, &mut polygon)?;
                stroke.close(start, &mut polygon)?;
                last = start;
            }
            _ => unreachable!("stroke centrelines are flattened before expansion"),
        }
    }
    Ok(result)
}

/// Outline of a stroked and dashed path in device space.
pub(crate) fn stroke_outline(
    path: &BezPath,
    matrix: [f64; 6],
    style: &PdfPathStyle,
) -> Result<BezPath> {
    let line = style.line;
    if !line.width.is_finite()
        || line.width < 0.0
        || !line.miter_limit.is_finite()
        || line.miter_limit < 1.0
        || !style.dash_phase.is_finite()
    {
        return Err(Error::argument("Invalid path stroke"));
    }
    let pen = Affine::new(style.stroke_matrix.unwrap_or(matrix));
    if !pen.is_finite() || pen.determinant().abs() < 1e-12 {
        return Ok(BezPath::new());
    }
    let [a, b, c, d, ..] = pen.as_coeffs();
    let (sx, sy) = (a.hypot(b), c.hypot(d));
    let scale = sx.max(sy);
    // Dash lengths are measured along the flattened centreline in pen
    // space. Bound device-space deviation even under anisotropic scaling.
    let mut local = BezPath::new();
    flatten(
        path,
        pen.inverse() * Affine::new(matrix),
        Flatness::Chord(FLATTEN_TOLERANCE / (sx + sy).max(1.0)),
        |el| local.push(el),
    )?;
    if style.dashes.is_empty() && line.cap == PdfLineCap::Butt && line.join == PdfLineJoin::Miter {
        if is_hairline(style) {
            // Expand a hairline after projecting its centreline. Its radius
            // is half a device pixel along either axis, even with a skewed pen.
            return miter_outline(
                &(pen * local),
                Affine::IDENTITY,
                PdfPathStroke { width: 1., ..line },
            );
        }
        return miter_outline(&local, pen, line);
    }
    let mut stroke = Stroke::new(if is_hairline(style) {
        1.0 / scale
    } else {
        line.width
    })
    .with_miter_limit(line.miter_limit)
    .with_caps(match line.cap {
        PdfLineCap::Butt => Cap::Butt,
        PdfLineCap::Round => Cap::Round,
        PdfLineCap::Square => Cap::Square,
    })
    .with_join(match line.join {
        PdfLineJoin::Miter => Join::Miter,
        PdfLineJoin::Round => Join::Round,
        PdfLineJoin::Bevel => Join::Bevel,
    });
    if !style.dashes.is_empty() {
        let mut dashes = style.dashes.clone();
        let total: f64 = dashes.iter().sum();
        if dashes.len() > 4096 {
            return Err(Error::limit("Too many stroke dashes"));
        }
        if dashes.iter().any(|v| !v.is_finite() || *v < 0.0) || total <= 0.0 {
            return Err(Error::argument("Invalid dash pattern"));
        }
        if dashes.len() % 2 == 1 {
            dashes.extend_from_within(..);
        }
        // A pattern far below one pixel is a continuous line at this scale.
        if total * scale > 0.05 {
            if local.perimeter(0.5 / scale) / total * dashes.len() as f64 > Limits::MAX_ITEMS as f64
            {
                return Err(Error::limit("Dash expansion exceeds the segment limit"));
            }
            stroke = stroke.with_dashes(style.dash_phase, dashes);
        }
    }
    let outline = kurbo::stroke(
        local,
        &stroke,
        &StrokeOpts::default(),
        JOIN_TOLERANCE / scale,
    );
    Ok(pen * outline)
}

fn is_hairline(style: &PdfPathStyle) -> bool {
    style.line.width == 0.0
}

/// Charge work before visiting each clipped span. Emit both pixels in
/// segment order so intersections blend against the preceding segment.
pub(super) enum HairlineStep {
    Span(usize),
    Pixel(u32, u32, u8),
}

/// Validate the entire open polyline before writing any pixels. Curves,
/// multiple subpaths and non-default joins use the outline stroker.
pub(super) fn hairline(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    style: &PdfPathStyle,
    mut draw: impl FnMut(HairlineStep) -> Result<()>,
) -> Result<bool> {
    let elements = path.elements();
    if !(2..=1_048_576).contains(&elements.len())
        || style.line.miter_limit > 1e7
        || (elements.len() > 2
            && (style.line.cap != PdfLineCap::Butt || style.line.join != PdfLineJoin::Miter))
    {
        return Ok(false);
    }
    let affine = Affine::new(matrix);
    let valid = |point: Point| {
        let p = affine * point;
        p.x.abs() <= 1e7 && p.y.abs() <= 1e7
    };
    let [PathEl::MoveTo(start), lines @ ..] = elements else {
        return Ok(false);
    };
    if !valid(*start)
        || !lines
            .iter()
            .all(|el| matches!(el, PathEl::LineTo(p) if valid(*p)))
    {
        return Ok(false);
    }
    let mut p = affine * *start;
    for line in lines {
        let PathEl::LineTo(end) = line else {
            unreachable!()
        };
        let mut q = affine * *end;
        if style.line.cap != PdfLineCap::Butt {
            let direction = q - p;
            let length = direction.hypot();
            if length == 0. {
                return Ok(false);
            }
            let extent = if style.line.cap == PdfLineCap::Round {
                std::f64::consts::FRAC_PI_8
            } else {
                0.5
            };
            let delta = direction / length * extent;
            p -= delta;
            q += delta;
        }
        hairline_segment(region, p, q, &mut draw)?;
        p = q;
    }
    Ok(true)
}

/// Keep the endpoint phase before clipping so tile and full-page samples
/// of the same Wu line agree, even at partial end spans.
#[allow(clippy::many_single_char_names)]
fn hairline_segment(
    region: Bounds,
    p: Point,
    q: Point,
    draw: &mut impl FnMut(HairlineStep) -> Result<()>,
) -> Result<()> {
    let [mut x0, mut y0, mut x1, mut y1] = [p.x, p.y, q.x, q.y].map(|x| (64. * x).floor() as i64);
    let vertical = (y1 - y0).abs() > (x1 - x0).abs();
    if vertical {
        std::mem::swap(&mut x0, &mut y0);
        std::mem::swap(&mut x1, &mut y1);
    }
    if x0 > x1 {
        std::mem::swap(&mut x0, &mut x1);
        std::mem::swap(&mut y0, &mut y1);
    }
    if x0 == x1 {
        return Ok(());
    }
    let (left, top, width, height) = (
        i64::from(region.left()),
        i64::from(region.top()),
        i64::from(region.width()),
        i64::from(region.height()),
    );
    let (start, end) = if vertical {
        (top, top + height)
    } else {
        (left, left + width)
    };
    let mut slope = (y1 - y0) as f64 / (x1 - x0) as f64;
    if x1 - x0 <= 256 * 64 {
        slope = (slope * 65_536.).trunc() / 65_536.;
    }
    let first = start.max(x0.div_euclid(64));
    let last = end.min((x1 + 63).div_euclid(64));
    for x in first..last {
        if (x - first) % 512 == 0 {
            draw(HairlineStep::Span((last - x).min(512) as usize))?;
        }
        let span = (x * 64 + 64).min(x1) - (x * 64).max(x0);
        let center = (y0 as f64 + (x * 64 + 32 - x0) as f64 * slope) / 64. + 0.5;
        let row = center.floor() as i64;
        let fraction = ((center - center.floor()) * 256.) as i64;
        for (y, weight) in [(row - 1, 255 - fraction), (row, fraction)] {
            let (i, j) = if vertical {
                (y - left, x - top)
            } else {
                (x - left, y - top)
            };
            if (0..width).contains(&i) && (0..height).contains(&j) {
                let coverage = (weight * span / 64) as u8;
                if coverage > 0 {
                    draw(HairlineStep::Pixel(
                        (i + left) as u32,
                        (j + top) as u32,
                        coverage,
                    ))?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(path: &BezPath, rule: PdfFillRule) -> Vec<u8> {
        let region = Bounds::full(8, 4);
        fill(region, path, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], rule).unwrap()
    }

    #[test]
    fn glyph_masks_compare_the_whole_path_and_keep_the_clipped_pen() {
        let mut masks = GlyphMasks::default();
        let region = Bounds::full(4, 8);
        let shape = |x| {
            let mut p = BezPath::new();
            p.move_to((0., 0.));
            p.line_to((x, 0.));
            p.line_to((600., 700.));
            p.line_to((0., 700.));
            p.close_path();
            p
        };
        let rule = PdfFillRule::NonZero;
        for kind in [
            GlyphKind::TrueType,
            GlyphKind::Type1C,
            GlyphKind::Overlapping,
            GlyphKind::Smooth,
        ] {
            for x in [500., 150., 500.] {
                let path = shape(x);
                // Both sides of the glyph fill the same region. A different
                // offset, scale or first line must still change the mask.
                for (dx, scale) in [(0., 0.01), (-2., 0.01), (-2.25, 0.01), (-2.25, 0.011)] {
                    let m = [scale, 0., 0., -0.01, dx, 7.];
                    let expected = match kind {
                        GlyphKind::TrueType => truetype_fill(region, &path, m, rule),
                        GlyphKind::Type1C => type1c_fill(region, &path, m, rule),
                        GlyphKind::Overlapping => overlapping_fill(region, &path, m, rule),
                        GlyphKind::Smooth => smooth_fill(region, &path, m, rule),
                    }
                    .unwrap();
                    for _ in 0..2 {
                        assert_eq!(
                            masks.coverage(kind, region, &path, m, rule).unwrap(),
                            expected
                        );
                    }
                }
            }
        }
        assert_eq!(masks.0.len(), 16);
    }

    #[test]
    fn fractional_edges_and_fill_rules() {
        let mut path = kurbo::Rect::new(1.25, 1.0, 5.5, 3.5).to_path(0.1);
        let c = cover(&path, PdfFillRule::NonZero);
        assert_eq!(&c[8..16], [0, 191, 255, 255, 255, 128, 0, 0]);
        assert_eq!(c[3 * 8 + 3], 128);
        assert_eq!(c[3], 0);
        path.extend(kurbo::Rect::new(2.0, 1.0, 4.0, 3.0).to_path(0.1));
        assert_eq!(cover(&path, PdfFillRule::NonZero)[8 + 3], 255);
        assert_eq!(cover(&path, PdfFillRule::EvenOdd)[8 + 3], 0);
    }

    #[test]
    fn paths_beyond_the_region_are_clipped() {
        let path = kurbo::Rect::new(-1e6, -1e6, 1e6, 1e6).to_path(0.1);
        assert!(cover(&path, PdfFillRule::NonZero).iter().all(|&v| v == 255));
    }

    #[test]
    fn segment_intersections_on_half_covered_pixels_keep_their_rounding() {
        let transform = [1., 0., 0., -1., 0., 540.];
        let sample = |path: &BezPath, width: f64, x: usize, y: usize| {
            let style = PdfPathStyle {
                line: PdfPathStroke {
                    width,
                    ..Default::default()
                },
                ..Default::default()
            };
            let outline = stroke_outline(path, transform, &style).unwrap();
            let mask = fill_stroke(Bounds::full(720, 540), &outline, PdfFillRule::NonZero).unwrap();
            mask[720 * y + x]
        };
        let mut curve = BezPath::new();
        curve.move_to((40., 495.2));
        curve.curve_to((240., 513.2), (480., 477.2), (680., 495.2));
        assert_eq!(sample(&curve, 1.2, 318, 42), 127);

        let mut corner = BezPath::new();
        corner.move_to((80.93, 94.71));
        corner.line_to((58.31, 97.08));
        corner.line_to((72.73, 79.5));
        assert_eq!(sample(&corner, 0.8, 58, 442), 128);
        corner.close_path();
        assert_eq!(sample(&corner, 0., 58, 442), 128);
    }

    #[test]
    fn hairline_width_is_one_device_pixel_in_both_directions() {
        let mut path = BezPath::new();
        path.move_to((1., 2.));
        path.line_to((3., 2.));
        path.line_to((3., 7.));
        let style = PdfPathStyle {
            line: PdfPathStroke {
                width: 0.,
                ..Default::default()
            },
            ..Default::default()
        };
        let outline = stroke_outline(&path, [3., 0., 0., 1., 0., 0.], &style).unwrap();
        let mask = fill_stroke(Bounds::full(12, 8), &outline, PdfFillRule::NonZero).unwrap();
        let at = |x: usize, y: usize| mask[12 * y + x];
        assert_eq!([at(4, 1), at(4, 2), at(4, 3)], [128, 128, 0]);
        assert_eq!([at(7, 4), at(8, 4), at(9, 4)], [0, 128, 128]);
    }

    #[test]
    fn stroke_uses_its_own_matrix_and_dashes() {
        let mut path = BezPath::new();
        path.move_to((0.0, 1.0));
        path.line_to((4.0, 1.0));
        let style = PdfPathStyle {
            dashes: vec![1.0],
            stroke_matrix: Some([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]),
            ..Default::default()
        };
        let outline = stroke_outline(&path, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0], &style).unwrap();
        let c = cover(&outline, PdfFillRule::NonZero);
        assert_eq!(&c[8..16], [255, 255, 0, 0, 255, 255, 0, 0]);
        assert_eq!(&c[16..24], [255, 255, 0, 0, 255, 255, 0, 0]);
        assert!(c[..8].iter().all(|&v| v == 0));
    }

    #[test]
    fn smooth_fill_handles_curves_and_overlapping_contours() {
        let region = Bounds::full(16, 16);
        let circle = kurbo::Circle::new((8.0, 8.0), 4.2).to_path(0.01);
        let a = smooth_fill(
            region,
            &circle,
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            PdfFillRule::NonZero,
        )
        .unwrap();
        let area: f64 = a.iter().map(|&v| f64::from(v) / 255.0).sum();
        let expected = std::f64::consts::PI * 4.2 * 4.2;
        assert!(
            (area - expected).abs() < 0.7,
            "circle smooth area={area}, expected={expected}"
        );

        // Two overlapping same-winding rectangles inside pixel (2, 2) must cover
        // their union (0.75 of pixel), not their clamped sum (1.0).
        let mut overlap = kurbo::Rect::new(2.0, 2.0, 2.5, 3.0).to_path(0.1);
        overlap.extend(kurbo::Rect::new(2.25, 2.0, 2.75, 3.0).to_path(0.1));
        let ov = smooth_fill(
            region,
            &overlap,
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            PdfFillRule::NonZero,
        )
        .unwrap();
        assert_eq!(ov[2 * 16 + 2], 191);
    }
}
