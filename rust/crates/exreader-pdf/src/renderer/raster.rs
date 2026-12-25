// SPDX-License-Identifier: MIT

//! Scanline and analytic coverage for filled and stroked paths.
//!
//! Ordinary fills, strokes, clips, and large glyph outlines flatten curves in
//! device space and integrate continuous horizontal spans across four vertical
//! subpixel rows (`+0.125`, `+0.375`, `+0.625`, `+0.875`). Axis-aligned single
//! (or repeated identical) rectangles compute exact pixel overlap areas. Small
//! upright Type 1 masks use signed cell areas. Other small glyphs use denser
//! span sampling. Both methods keep the same phase across tile boundaries.

use exreader_core::error::{Error, Limits, Result};
use hayro_interpret::kurbo::{
    self, Affine, BezPath, Cap, Join, PathEl, Point, Shape, Stroke, StrokeOpts,
};

use super::surface::{Bounds, PdfFillRule, PdfLineCap, PdfLineJoin, PdfPathStyle};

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
    Glyph,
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
        Flatness::Glyph | Flatness::Type1C => 1.0 / 64.0,
    };
    let limit = tolerance * tolerance;
    // The outline and its pen are quantized separately. Rounding their
    // sum instead causes the same glyph to change between placements.
    let [xx, xy, yx, yy, tx, ty] = affine.as_coeffs();
    // Resolve the vertical phase around the nearest baseline, so exact
    // half-subpixel ties stay unchanged when an integer tile shift moves
    // the pen across zero.
    let baseline = (ty + 0.5).floor();
    let pen_y = baseline * 64.0 - ((baseline - ty) * 64.0).round();
    let pen_x = (tx * 64.0 + 0.5).floor();
    let project = |point: Point| match flatness {
        Flatness::Chord(_) => affine * point,
        Flatness::Glyph | Flatness::Type1C => {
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
                        Flatness::Chord(_) => distance_squared(b, cur, dx, dy, denom) <= limit,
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
    fill_with(region, path, matrix, rule, FLATTEN_TOLERANCE, true)
}

/// Coverage for a stroked outline: preserves exact rectangle areas for single
/// axis-aligned segments while flattening curved stroke offsets accurately.
pub(super) fn fill_stroke(region: Bounds, path: &BezPath, rule: PdfFillRule) -> Result<Vec<u8>> {
    fill_with(
        region,
        path,
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        rule,
        STROKE_FLATTEN_TOLERANCE,
        true,
    )
}

/// Four-subrow scanline coverage for large or rotated embedded glyph outlines.
pub(super) fn fill_glyph_outline(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    fill_with(region, path, matrix, rule, FLATTEN_TOLERANCE, false)
}

fn fill_with(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
    tolerance: f64,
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
    let raw_edges = flatten_edges(path, affine, Flatness::Chord(tolerance))?;
    if raw_edges.is_empty() {
        return Ok(vec![0; region.area()]);
    }
    if allow_rect_shortcut && let Some(mask) = repeated_rectangle(region, &raw_edges, rule) {
        return Ok(mask);
    }
    Ok(scanlines(region, &raw_edges, rule, 4))
}

// Small upright Type 1 masks use signed double areas on a 24.8 grid.
// An edge contributes a trapezoid to the current pixel and its full signed
// height to every pixel to the right. Store the two deltas, then integrate
// each row once. This avoids sorting intersections for every subpixel row.
fn type1_area(region: Bounds, edges: &[RawEdge], rule: PdfFillRule) -> Vec<u8> {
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
    let iy = |y: f64| (y * 256.).ceil() as i64 - y_origin * UNIT;
    let (mut ax, mut bx, mut ay, mut by) = (ix(edge.x0), ix(edge.x1), iy(edge.y0), iy(edge.y1));
    if ay == by {
        return;
    }
    // Area uses the font's upward y axis, while rows increase downward.
    let mut sign = -1i64;
    if ay > by {
        std::mem::swap(&mut ay, &mut by);
        std::mem::swap(&mut ax, &mut bx);
        sign = 1;
    }
    let start = ay.max(0) / UNIT;
    let end = ((by + UNIT - 1) / UNIT).min(i64::from((cells.len() / width as usize) as u32));
    let x_at = |y: i64| ax + ((bx - ax) * (y - ay)).div_euclid(by - ay);
    for row in start..end {
        let top = ay.max(row * UNIT);
        let bottom = by.min((row + 1) * UNIT);
        let offset = row as usize * width as usize;
        let output = &mut cells[offset..offset + width as usize];
        let (x0, x1) = (x_at(top), x_at(bottom));
        let (left, right, from, to) = if x0 <= x1 {
            (x0, x1, top, bottom)
        } else {
            (x1, x0, bottom, top)
        };
        if right <= 0 {
            output[0] += sign * (bottom - top) * 2 * UNIT;
            continue;
        }
        // Intersections on vertical boundaries round toward positive
        // device y. Preserve the winding that enters from left of the tile.
        let y_at = |x: i64| from - ((from - to) * (x - left)).div_euclid(right - left);
        if left < 0 {
            output[0] += sign * (y_at(0) - from).abs() * 2 * UNIT;
        }
        let begin = left.max(0) / UNIT;
        let stop = ((right - 1).max(left) / UNIT + 1).min(i64::from(width));
        for col in begin..stop {
            let base = col * UNIT;
            let first = left.max(base);
            let last = right.min(base + UNIT);
            let lo = if first == left { from } else { y_at(first) };
            let hi = if last == right { to } else { y_at(last) };
            let delta = sign * (hi - lo).abs();
            let distance = first + last - 2 * base;
            output[col as usize] += delta * (2 * UNIT - distance);
            if col as usize + 1 < output.len() {
                output[col as usize + 1] += delta * distance;
            }
        }
    }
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
    Ok(type1_area(region, &edges, rule))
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
    let mut stroke = Stroke::new(if is_hairline(matrix, style) {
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

fn is_hairline(matrix: [f64; 6], style: &PdfPathStyle) -> bool {
    let [a, b, c, d, ..] = style.stroke_matrix.unwrap_or(matrix);
    let max_scale = f64::midpoint((a + d).hypot(b - c), (a - d).hypot(b + c));
    style.line.width == 0. || (style.stroke_matrix.is_some() && style.line.width * max_scale < 1.0)
}

/// Wu coverage for a single device hairline. Keep the endpoint phase
/// before clipping so tile and full-page samples use the same origin.
#[allow(clippy::many_single_char_names)]
pub(super) fn hairline(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    style: &PdfPathStyle,
) -> Option<Vec<u8>> {
    if !is_hairline(matrix, style) || !style.dashes.is_empty() {
        return None;
    }
    let [PathEl::MoveTo(a), PathEl::LineTo(b)] = path.elements() else {
        return None;
    };
    let (mut p, mut q) = (Affine::new(matrix) * *a, Affine::new(matrix) * *b);
    let direction = q - p;
    if direction.hypot() == 0. || [p.x, p.y, q.x, q.y].iter().any(|v| v.abs() > 1e7) {
        return None;
    }
    let extend = match style.line.cap {
        PdfLineCap::Butt => 0.,
        PdfLineCap::Round => std::f64::consts::FRAC_PI_8,
        PdfLineCap::Square => 0.5,
    };
    let delta = direction * (extend / direction.hypot());
    p -= delta;
    q += delta;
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
        return None;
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
    let mut mask = vec![0; region.area()];
    let mut slope = (y1 - y0) as f64 / (x1 - x0) as f64;
    if x1 - x0 <= 256 * 64 {
        slope = (slope * 65_536.).trunc() / 65_536.;
    }
    for x in start.max(x0.div_euclid(64))..end.min((x1 + 63).div_euclid(64)) {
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
                mask[(j * width + i) as usize] = (weight * span / 64) as u8;
            }
        }
    }
    Some(mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(path: &BezPath, rule: PdfFillRule) -> Vec<u8> {
        let region = Bounds::full(8, 4);
        fill(region, path, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], rule).unwrap()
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
