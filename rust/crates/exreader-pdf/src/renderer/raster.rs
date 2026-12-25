// SPDX-License-Identifier: MIT

//! Scanline coverage for filled and stroked paths.
//!
//! Match the public drawing canvas for ordinary paths. Device rectangles
//! use exact pixel areas. For paths outside the fixed-point range, integrate
//! horizontal spans on sixteen sample lines per pixel.

use exreader_core::error::{Error, Limits, Result};
use hayro_interpret::kurbo::{self, Affine, BezPath, Cap, Join, PathEl, Shape, Stroke, StrokeOpts};

use super::surface::{Bounds, PdfFillRule, PdfLineCap, PdfLineJoin, PdfPathStyle};

const LINES: u32 = 16;
/// Flattening tolerance in device pixels.
const TOLERANCE: f64 = 0.05;

struct Edge {
    top: f64,
    bottom: f64,
    x: f64,
    slope: f64,
    winding: i32,
}

/// Path coverage for `region`, one byte per pixel.
#[allow(clippy::many_single_char_names)]
pub(super) fn fill(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    use tiny_skia::{FillRule, Mask, PathBuilder, Transform};
    if region.area() == 0 {
        return Ok(Vec::new());
    }
    if path.elements().len() > Limits::MAX_ITEMS {
        return Err(Error::limit("Path segment budget exceeded"));
    }
    // Rasterize against a path-local, integer-aligned origin. Clipping the
    // curves to a tile before Skia computes edge coverage changes the result.
    // Bound scratch storage independently of page dimensions. Larger paths
    // use the translation-invariant f64 scan converter directly in the tile.
    let affine = Affine::new(matrix);
    if !affine.is_finite() || !path.is_finite() {
        return Err(Error::argument("Invalid path coordinate"));
    }
    let device = affine * path;
    let bounds = device.control_box();
    let (ox, oy) = (bounds.x0.floor(), bounds.y0.floor());
    let (w, h) = (
        (bounds.x1.ceil() - ox) as u32,
        (bounds.y1.ceil() - oy) as u32,
    );
    if w == 0 || h == 0 {
        return Ok(vec![0; region.area()]);
    }
    if let Some(rect) = super::surface::ClipRect::from_path(path, matrix) {
        return Ok(rect.area_mask(region));
    }
    if w > 1024 || h > 1024 || w * h > 65_536 {
        return scanlines(region, path, matrix, rule);
    }
    let mut builder = PathBuilder::new();
    for &el in device.elements() {
        let xy = |p: kurbo::Point| ((p.x - ox) as f32, (p.y - oy) as f32);
        match el {
            PathEl::MoveTo(p) => {
                let (x, y) = xy(p);
                builder.move_to(x, y);
            }
            PathEl::LineTo(p) => {
                let (x, y) = xy(p);
                builder.line_to(x, y);
            }
            PathEl::QuadTo(q, p) => {
                let (a, b) = xy(q);
                let (x, y) = xy(p);
                builder.quad_to(a, b, x, y);
            }
            PathEl::CurveTo(q, r, p) => {
                let (a, b) = xy(q);
                let (c, d) = xy(r);
                let (x, y) = xy(p);
                builder.cubic_to(a, b, c, d, x, y);
            }
            PathEl::ClosePath => builder.close(),
        }
    }
    let mut out = vec![0; region.area()];
    let Some(path) = builder.finish() else {
        return Ok(out);
    };
    let mut mask = Mask::new(w, h).ok_or_else(|| Error::limit("Path mask too large"))?;
    let rule = match rule {
        PdfFillRule::NonZero => FillRule::Winding,
        PdfFillRule::EvenOdd => FillRule::EvenOdd,
    };
    mask.fill_path(&path, rule, true, Transform::identity());
    let dx = f64::from(region.left()) - ox;
    let dy = f64::from(region.top()) - oy;
    let src_x = dx.max(0.) as usize;
    let dst_x = (-dx).max(0.) as usize;
    let width = region.width() as usize;
    let count = (w as usize)
        .saturating_sub(src_x)
        .min(width.saturating_sub(dst_x));
    if count > 0 {
        for (y, row) in out.chunks_exact_mut(width).enumerate() {
            let sy = dy + y as f64;
            if (0.0..f64::from(h)).contains(&sy) {
                let start = sy as usize * w as usize + src_x;
                row[dst_x..dst_x + count].copy_from_slice(&mask.data()[start..start + count]);
            }
        }
    }
    Ok(out)
}

pub(super) fn scanlines(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
) -> Result<Vec<u8>> {
    scanlines_at(region, path, matrix, rule, LINES)
}

pub(super) fn scanlines_at(
    region: Bounds,
    path: &BezPath,
    matrix: [f64; 6],
    rule: PdfFillRule,
    lines: u32,
) -> Result<Vec<u8>> {
    let (width, height) = (region.width() as usize, region.height() as usize);
    let mut out = vec![0; width * height];
    if out.is_empty() || path.elements().is_empty() {
        return Ok(out);
    }
    let origin = Affine::translate((-f64::from(region.left()), -f64::from(region.top())));
    let transform = origin * Affine::new(matrix);
    let mut edges = Vec::new();
    let mut valid = true;
    let limit = f64::from(region.height());
    {
        let mut start = kurbo::Point::ZERO;
        let mut last = kurbo::Point::ZERO;
        let mut line = |a: kurbo::Point, b: kurbo::Point| {
            valid &= a.is_finite() && b.is_finite();
            let (p, q, winding) = if a.y <= b.y { (a, b, 1) } else { (b, a, -1) };
            if p.y >= q.y || q.y <= 0.0 || p.y >= limit {
                return;
            }
            let slope = (q.x - p.x) / (q.y - p.y);
            edges.push(Edge {
                top: p.y,
                bottom: q.y,
                x: p.x,
                slope,
                winding,
            });
        };
        kurbo::flatten(transform * path, TOLERANCE, |el| match el {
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
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
        });
        line(last, start);
    }
    if !valid {
        return Err(Error::argument("Invalid path coordinate"));
    }
    if edges.len() > Limits::MAX_ITEMS {
        return Err(Error::limit("Path segment budget exceeded"));
    }
    edges.sort_unstable_by(|a, b| a.top.total_cmp(&b.top));

    let mut next = 0;
    let mut active: Vec<usize> = Vec::new();
    let mut crossings: Vec<(f64, i32)> = Vec::new();
    // Difference buffers: whole-pixel runs and fractional corrections.
    let mut runs = vec![0f64; width + 2];
    let extent = f64::from(region.width());
    for y in 0..height {
        let row_end = y as f64 + 1.0;
        while next < edges.len() && edges[next].top < row_end {
            active.push(next);
            next += 1;
        }
        active.retain(|&i| edges[i].bottom > y as f64);
        if active.is_empty() {
            continue;
        }
        runs.fill(0.0);
        let mut touched = false;
        for line in 0..lines {
            let at = y as f64 + (f64::from(line) + 0.5) / f64::from(lines);
            crossings.clear();
            for &i in &active {
                let e = &edges[i];
                if e.top <= at && at < e.bottom {
                    crossings.push((e.x + (at - e.top) * e.slope, e.winding));
                }
            }
            crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for pair in crossings.windows(2) {
                winding += pair[0].1;
                let inside = match rule {
                    PdfFillRule::NonZero => winding != 0,
                    PdfFillRule::EvenOdd => winding % 2 != 0,
                };
                let (l, r) = (pair[0].0.clamp(0.0, extent), pair[1].0.clamp(0.0, extent));
                if inside && r > l {
                    span(&mut runs, l, r);
                    touched = true;
                }
            }
        }
        if touched {
            let mut sum = 0.0;
            for (value, delta) in out[y * width..(y + 1) * width].iter_mut().zip(&runs) {
                sum += delta;
                *value = (sum * 255.0 / f64::from(lines) + 1e-9)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(out)
}

/// Add the exact horizontal coverage of `l..r` to a difference buffer.
fn span(runs: &mut [f64], l: f64, r: f64) {
    let mut edge = |x: f64, sign: f64| {
        let i = x as usize;
        let covered = 1.0 - (x - i as f64);
        runs[i] += sign * covered;
        runs[i + 1] += sign * (1.0 - covered);
    };
    edge(l, 1.0);
    edge(r, -1.0);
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
    let local = pen.inverse() * Affine::new(matrix) * path;
    let [a, b, c, d, ..] = pen.as_coeffs();
    let scale = a.hypot(b).max(c.hypot(d));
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
    let outline = kurbo::stroke(local, &stroke, &StrokeOpts::default(), TOLERANCE / scale);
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
}
