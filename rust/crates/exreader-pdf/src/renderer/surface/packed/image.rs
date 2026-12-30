// SPDX-License-Identifier: MIT

//! For an axis-aligned image the two subpixel locations in each column
//! are independent of the row and vice versa. Compute them once per axis.
//! Retain the four original samples and the order of interpolation, mask
//! application, unpremultiplication and packing at half-byte ties.

use super::super::{
    Bitmap, Bounds, Error, MASK_GRAY, PdfBlendMode, PdfCanvas, PdfImageLayer, PixelFormat, Result,
    check_cancelled, rgb, texture_inverse,
};
use super::{Paint, Pixel, Target};
use crate::render::{ImageKey, MAX_IMAGE_BYTES, PageCache};
use crate::renderer::image::{Decoded, RgbImage};
use std::sync::Arc;

mod bands;

#[derive(Clone, Copy, Default)]
struct Tap {
    first: usize,
    next: usize,
    fraction: f64,
    mask: usize,
}

#[derive(Clone, Copy, Default)]
struct Axis {
    taps: [Tap; 2],
    count: usize,
}

impl Tap {
    #[inline]
    fn at(u: f64, n: u32, mask: u32, linear: bool) -> Self {
        let t = (u * f64::from(n) - if linear { 0.5 } else { 0.0 }).clamp(0., f64::from(n - 1));
        let first = t as usize;
        Self {
            first,
            next: (first + 1).min(n as usize - 1),
            fraction: if linear { t.fract() } else { 0. },
            mask: ((u * f64::from(mask)) as usize).min(mask as usize - 1),
        }
    }
}

impl Axis {
    fn at(pos: f64, scale: f64, offset: f64, n: u32, mask: u32, linear: bool) -> Result<Self> {
        let mut axis = Self::default();
        for delta in [0.25, 0.75] {
            let u = scale * (pos + delta) + offset;
            if !u.is_finite() {
                return Err(Error::limit("Affine image sample exceeds precision"));
            }
            if !(0.0..1.0).contains(&u) {
                continue;
            }
            axis.taps[axis.count] = Tap::at(u, n, mask, linear);
            axis.count += 1;
        }
        Ok(axis)
    }
}

fn row(src: &Bitmap, y: usize) -> &[Pixel] {
    let off = y * src.stride as usize;
    src.pixels[off..off + 4 * src.width as usize]
        .as_chunks::<4>()
        .0
}

/// Premultiply before integrating the samples. Four byte products fit
/// exactly in a u32, including on the partially covered outermost pixels.
#[inline]
fn nearest(rows: [&[Pixel]; 2], x: Axis, ny: usize) -> (Pixel, f64) {
    let [i, j] = x.taps.map(|s| s.first);
    let a = rows[0][i];
    if (ny == 1 || std::ptr::eq(rows[0], rows[1])) && (i == j || x.count == 1) {
        return (a, f64::from(a[3]) * (x.count * ny) as f64);
    }
    if x.count == 2 && ny == 2 {
        let b = rows[0][j];
        let c = rows[1][i];
        let d = rows[1][j];
        if (a[3] & b[3] & c[3] & d[3]) == 255 {
            let avg = |k: usize| {
                ((u16::from(a[k]) + u16::from(b[k]) + u16::from(c[k]) + u16::from(d[k]) + 2) >> 2)
                    as u8
            };
            return ([avg(0), avg(1), avg(2), 255], 1020.);
        }
    }
    let mut sum = [0u32; 3];
    let mut opacity = 0;
    for line in rows.iter().take(ny) {
        for tap in &x.taps[..x.count] {
            let p = line[tap.first];
            let alpha = u32::from(p[3]);
            opacity += alpha;
            for (v, c) in sum.iter_mut().zip(p) {
                *v += alpha * u32::from(c);
            }
        }
    }
    if opacity == 0 {
        return ([0; 4], 0.);
    }
    let [r, g, b] = sum.map(|v| ((v + opacity / 2) / opacity) as u8);
    ([r, g, b, 0], f64::from(opacity))
}

#[inline]
fn weighted(pixel: Pixel, weight: f64) -> [f64; 4] {
    let a = f64::from(pixel[3]) * weight;
    [
        a * f64::from(pixel[0]),
        a * f64::from(pixel[1]),
        a * f64::from(pixel[2]),
        a,
    ]
}

#[inline]
fn bilinear(rows: [&[Pixel]; 2], x: Tap, y: Tap) -> [f64; 4] {
    let x0 = 1. - x.fraction;
    let y0 = 1. - y.fraction;
    let a = weighted(rows[0][x.first], x0 * y0);
    let b = weighted(rows[0][x.next], x.fraction * y0);
    let c = weighted(rows[1][x.first], x0 * y.fraction);
    let d = weighted(rows[1][x.next], x.fraction * y.fraction);
    std::array::from_fn(|i| a[i] + b[i] + c[i] + d[i])
}

/// Round each half-weight independently, including a small complement.
/// Keep the original fractions in the taps for the half-byte fallback.
#[inline]
fn weights([a, b]: [Tap; 2]) -> [f32; 4] {
    let first = 0.5 * a.fraction;
    let second = 0.5 * b.fraction;
    [0.5 - first, first, 0.5 - second, second].map(|v| v as f32)
}

/// Two quarter-pixel samples give four nonnegative weights per axis.
/// With opaque texels, combine the vertical taps once per source column.
/// Discard the whole temporary row before writing any translucent source.
fn vertical(rows: [[&[Pixel]; 2]; 2], taps: [Tap; 2], out: &mut [[f32; 4]]) -> bool {
    let [[a, b], [c, d]] = rows;
    let [w0, w1, w2, w3] = weights(taps);
    let mut alpha = 255;
    if std::ptr::eq(b, c) {
        let middle = w1 + w2;
        for (((v, p), q), r) in out.iter_mut().zip(a).zip(b).zip(d) {
            alpha &= p[3] & q[3] & r[3];
            *v = std::array::from_fn(|i| {
                f32::from(p[i]) * w0 + f32::from(q[i]) * middle + f32::from(r[i]) * w3
            });
        }
    } else {
        for ((((v, p), q), r), s) in out.iter_mut().zip(a).zip(b).zip(c).zip(d) {
            alpha &= p[3] & q[3] & r[3] & s[3];
            *v = std::array::from_fn(|i| {
                f32::from(p[i]) * w0
                    + f32::from(q[i]) * w1
                    + f32::from(r[i]) * w2
                    + f32::from(s[i]) * w3
            });
        }
    }
    alpha == 255
}

#[inline]
fn horizontal(line: &[[f32; 4]], taps: [Tap; 2], [w0, w1, w2, w3]: [f32; 4]) -> Option<Pixel> {
    let [left, right] = taps;
    let a = line[left.first];
    let b = line[left.next];
    let d = line[right.next];
    let values: [f32; 4] = if left.next == right.first {
        let middle = w1 + w2;
        std::array::from_fn(|i| a[i] * w0 + b[i] * middle + d[i] * w3)
    } else {
        let c = line[right.first];
        std::array::from_fn(|i| a[i] * w0 + b[i] * w1 + c[i] * w2 + d[i] * w3)
    };
    // Each axis has at most six f32 roundings per term (weight, merge,
    // product and three additions). Nonnegative weights sum to one, so
    // 255 * ((1 + 2^-24)^12 - 1) < 0.00019 byte. Use the native 0.002
    // guard and redo close calls in the original f64 order.
    let pixel = values.map(|v| (v + 0.5) as u8);
    if values
        .iter()
        .zip(pixel)
        .any(|(&v, p)| (v - f32::from(p)).abs() >= 0.498)
    {
        return None;
    }
    Some(pixel)
}

/// Interior pixels use all four subpixel samples. Opaque flat areas of
/// a scan or diagram need no interpolation when *all* sixteen texels
/// match. Otherwise sum each bilinear result in the original tap order.
#[inline]
fn interior(rows: [[&[Pixel]; 2]; 2], x: [Tap; 2], y: [Tap; 2]) -> Pixel {
    let [left, right] = x;
    let [top, bottom] = y;
    let first = rows[0][0][left.first];
    if first[3] == 255
        && rows[1][1][right.next] == first
        && rows.iter().flatten().all(|line| {
            [
                line[left.first],
                line[left.next],
                line[right.first],
                line[right.next],
            ] == [first; 4]
        })
    {
        return first;
    }
    let a = bilinear(rows[0], left, top);
    let b = bilinear(rows[0], right, top);
    let c = bilinear(rows[1], left, bottom);
    let d = bilinear(rows[1], right, bottom);
    let [red, green, blue, alpha] = std::array::from_fn(|i| a[i] + b[i] + c[i] + d[i]);
    if alpha == 0. {
        return [0; 4];
    }
    let [r, g, b] = [red, green, blue].map(|v| (v / alpha + 0.5) as u8);
    [r, g, b, (alpha * 0.25 + 0.5) as u8]
}

#[inline]
fn mask_row(mask: &Bitmap, tap: Tap) -> &[u8] {
    let start = tap.mask * mask.stride as usize;
    &mask.pixels[start..start + mask.width as usize]
}

/// Compare full groups at once, including the short tail in the verdict.
fn uniform<T: Copy + Eq>(row: &[T], value: T) -> bool {
    let (blocks, tail) = row.as_chunks::<16>();
    blocks.iter().all(|block| *block == [value; 16]) && tail.iter().all(|&v| v == value)
}

/// Many scans have blank lines between the text. Checking the end and
/// midpoint first avoids a long prefix scan for a typical line of ink.
/// A hit still requires every source texel to have the same opaque value.
fn solid_line([[a, b], [c, d]]: [[&[Pixel]; 2]; 2]) -> Option<Pixel> {
    let value = a[0];
    let agrees = |line: &[Pixel]| {
        line[0] == value
            && line[line.len() / 2] == value
            && line[line.len() - 1] == value
            && uniform(line, value)
    };
    (value[3] == 255 && agrees(a) && agrees(b) && (std::ptr::eq(b, c) || agrees(c)) && agrees(d))
        .then_some(value)
}

/// A uniform opaque source under a nearest gray mask keeps its straight
/// color at every visible pixel. Each tap contributes exactly its mask
/// byte to the opacity sum, even when the mask and source sizes differ.
#[inline]
fn solid_mask(line: [&[u8]; 2], x: Axis, ny: usize) -> u16 {
    let [i, j] = x.taps.map(|tap| tap.mask);
    let sum = |row: &[u8]| u16::from(row[i]) + if x.count == 2 { u16::from(row[j]) } else { 0 };
    sum(line[0]) + if ny == 2 { sum(line[1]) } else { 0 }
}

#[inline]
fn sampled(
    rows: [[&[Pixel]; 2]; 2],
    x: Axis,
    y: Axis,
    linear: bool,
    mask: Option<&Bitmap>,
) -> (Pixel, f64) {
    if !linear && mask.is_none() {
        return nearest([rows[0][0], rows[1][0]], x, y.count);
    }
    let mut sums = [0.; 4];
    for (lines, &v) in rows.iter().zip(&y.taps[..y.count]) {
        let weights = mask.map(|m| mask_row(m, v));
        for &u in &x.taps[..x.count] {
            let coverage = weights.map_or(255, |line| line[u.mask]);
            if coverage == 0 {
                continue;
            }
            let sample = if linear {
                bilinear(*lines, u, v)
            } else {
                weighted(lines[0][u.first], 1.)
            };
            let alpha = f64::from(coverage) / 255.;
            for (sum, val) in sums.iter_mut().zip(sample) {
                *sum += val * alpha;
            }
        }
    }
    let opacity = sums[3];
    if opacity == 0. {
        return ([0; 4], 0.);
    }
    (sums.map(|v| (v / opacity + 0.5) as u8), opacity)
}

/// Sample four distinct positions for a rotated or sheared image. Do not
/// snap small off-diagonal coefficients to zero. Even a tiny shear can
/// move a channel across a rounding boundary at the far edge of a scan.
#[inline]
fn affine(src: &Bitmap, inv: [f64; 6], x: f64, y: f64, linear: bool, alpha: f64) -> Result<Pixel> {
    let mut color = [0.; 4];
    for (dx, dy) in super::super::SAMPLES {
        let (u, v) = super::super::apply_matrix(inv, x + dx, y + dy);
        if !u.is_finite() || !v.is_finite() {
            return Err(Error::limit("Affine image sample exceeds precision"));
        }
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            continue;
        }
        let a = Tap::at(u, src.width, 1, linear);
        let b = Tap::at(v, src.height, 1, linear);
        let top = row(src, b.first);
        let sample = if linear {
            bilinear([top, row(src, b.next)], a, b)
        } else {
            weighted(top[a.first], 1.)
        };
        for (sum, value) in color.iter_mut().zip(sample) {
            *sum += value;
        }
    }
    let [r, g, b, a] = color;
    if a == 0. {
        return Ok([0; 4]);
    }
    let [r, g, b] = [r, g, b].map(|v| (v / a + 0.5) as u8);
    Ok([r, g, b, (a * alpha * 0.25 + 0.5) as u8])
}

impl PdfCanvas<'_> {
    /// Reuse a sampled RGB layer independently of the page's clip,
    /// backdrop and blend mode. The interpreter already charged the source
    /// dimensions. Even a hit pays the usual affine sampling work.
    pub(in crate::renderer) fn cached_image(
        &mut self,
        cache: &PageCache,
        object: RgbImage,
        matrix: [f64; 6],
        alpha: f64,
        decode: impl FnOnce() -> Result<Option<Arc<Decoded>>>,
    ) -> Result<bool> {
        if (matrix[1] != 0. || matrix[2] != 0.) && object.mask.is_some()
            || !matches!(texture_inverse(matrix), Ok(Some(_)))
            || self.layers.iter().any(|l| l.knockout)
            || Target::new(self).is_none()
        {
            return Ok(false);
        }
        let mut local = matrix;
        local[4] -= f64::from(self.image_origin[0]);
        local[5] -= f64::from(self.image_origin[1]);
        let r = self.clipped().transformed_unit(local);
        // Only a uniform color under a nearest gray mask can qualify
        // for the one-byte representation. Recheck after decoding.
        let limit = if object.mask.is_some() && !object.interpolate {
            MAX_IMAGE_BYTES
        } else {
            MAX_IMAGE_BYTES / 4
        };
        if !(1..=limit).contains(&r.area()) {
            return Ok(false);
        }
        let key = ImageKey {
            object,
            matrix: matrix.map(f64::to_bits),
            alpha: alpha.to_bits(),
            origin: self.image_origin,
            rect: [r.l, r.t, r.r, r.b],
        };
        if let Some(stored) = cache.sampled_image(key) {
            return self.run(|canvas| {
                let mut cost = canvas.image_cost(object.interpolate);
                if object.mask.is_some() {
                    cost += Self::sample_cost(false);
                }
                canvas.charge(r.area().saturating_mul(cost))?;
                let control = canvas.control;
                let Some(mut target) = Target::new(canvas) else {
                    return Ok(false);
                };
                let paint = Paint {
                    mode: target.state.blend,
                    isolated: target.isolated,
                    display: false,
                };
                let image = &stored.bitmap;
                for (y, src) in r
                    .rows()
                    .zip(image.pixels.chunks_exact(image.stride as usize))
                {
                    check_cancelled(control)?;
                    let Some((dest, clip)) = target.row(r, y) else {
                        continue;
                    };
                    if let Some(solid) = stored.solid {
                        if uniform(src, src[0]) {
                            paint.constant_mask(dest, clip, solid, src[0]);
                        } else {
                            paint.solid_mask(dest, clip, solid, src.iter().copied());
                        }
                        continue;
                    }
                    let replace = clip.is_none() && paint.mode == PdfBlendMode::Normal;
                    let src = src.as_chunks::<4>().0;
                    if object.mask.is_some() && src.iter().all(|p| p[3] == 0) {
                        continue;
                    }
                    if replace && src.iter().all(|p| p[3] == 255) {
                        dest.copy_from_slice(src);
                        continue;
                    }
                    for (x, (dst, &fg)) in dest.iter_mut().zip(src).enumerate() {
                        *dst = paint.texture(*dst, fg, clip.map_or(255, |m| m[x]));
                    }
                }
                Ok(true)
            });
        }
        if let Some(image) = decode()? {
            let layer = &image.layer;
            self.raster_image(
                &layer.bitmap,
                Some(layer),
                None,
                matrix,
                alpha,
                Some((cache, key)),
            )?;
        }
        Ok(true)
    }

    pub(in super::super) fn packed_image(
        &mut self,
        layer: &PdfImageLayer,
        r: Bounds,
        inv: [f64; 6],
        origin: [f64; 2],
        alpha: f64,
        record: Option<(&PageCache, ImageKey)>,
    ) -> Result<bool> {
        let [sx, b, c, sy, tx, ty] = inv;
        let src = &layer.bitmap;
        let skew = b != 0. || c != 0.;
        if src.channels != 4 || skew && layer.mask.is_some() {
            return Ok(false);
        }
        let mask = match layer.mask.as_deref() {
            None => None,
            Some(m)
                if layer.mask_mode == MASK_GRAY
                    && layer.matte.is_none()
                    && !m.interpolate
                    && m.mask.is_none()
                    && m.bitmap.channels == 1 =>
            {
                Some(&m.bitmap)
            }
            _ => return Ok(false),
        };
        let control = self.control;
        let Some(target) = Target::new(self) else {
            return Ok(false);
        };
        let paint = Paint {
            mode: target.state.blend,
            isolated: target.isolated,
            display: false,
        };
        let linear = layer.interpolate;
        let mw = mask.map_or(1, |m| m.width);
        let mh = mask.map_or(1, |m| m.height);
        // Bound the validation scan by the destination area. Keep the
        // original cancellation cadence for callers with a control.
        let solid = if !linear
            && mask.is_some()
            && control.is_none()
            && src.width as usize * src.height as usize <= r.area().saturating_mul(8)
        {
            let first = row(src, 0)[0];
            (first[3] == 255 && (0..src.height as usize).all(|y| uniform(row(src, y), first)))
                .then_some(first)
        } else {
            None
        };
        let cols = if skew {
            Vec::new()
        } else {
            r.columns()
                .map(|x| Axis::at(f64::from(x) + origin[0], sx, tx, src.width, mw, linear))
                .collect::<Result<Vec<_>>>()?
        };
        let format = if solid.is_some() {
            PixelFormat::Gray8
        } else {
            PixelFormat::Rgba8
        };
        let channels = format.channels() as usize;
        let mut samples = record
            .filter(|_| r.area() <= MAX_IMAGE_BYTES / channels)
            .map(|_| Bitmap::new(r.width(), r.height(), format))
            .transpose()?;
        // Limit both temporary storage (128 KiB) and work on narrow tiles.
        let line_width = if linear
            && !skew
            && mask.is_none()
            && alpha.to_bits() == 1f64.to_bits()
            && r.width() >= 16
            && src.width <= 8192
            && src.width <= r.width() * 3
        {
            src.width as usize
        } else {
            0
        };
        // Horizontal weights repeat for every row. Keep the line and
        // these weights together within the 128 KiB scratch allowance.
        // Wider rows still use the original taps and compute on demand.
        let kernels: Vec<_> = if line_width != 0 && cols.len() <= 8192 - line_width {
            cols.iter().map(|x| weights(x.taps)).collect()
        } else {
            Vec::new()
        };
        let whole_columns =
            (line_width != 0 || solid.is_some()) && cols.iter().all(|x| x.count == 2);
        // Cap both the amount of scratch storage across workers and the
        // number of threads used by one page. Small images stay serial.
        let limit = if skew {
            r.area() / 32_768
        } else if let Some(lines) = (8192 - kernels.len()).checked_div(line_width) {
            (r.area() / 98_304).min(lines)
        } else {
            r.area() / 262_144
        };
        let band = bands::Band {
            area: r,
            target,
            samples: samples.as_mut().map(|s| s.pixels.as_mut_slice()),
        };
        band.draw(
            control,
            limit,
            |bands::Band {
                 area: r,
                 mut target,
                 mut samples,
             },
             control| {
                let mut line = vec![[0.; 4]; line_width];
                for y in r.rows() {
                    check_cancelled(control)?;
                    if skew {
                        let Some((dest, clip)) = target.row(r, y) else {
                            continue;
                        };
                        let mut saved = samples.as_mut().map(|image| {
                            let start = r.index(r.l, y);
                            &mut image.as_chunks_mut::<4>().0[start..start + dest.len()]
                        });
                        for (i, (dst, x)) in dest.iter_mut().zip(r.columns()).enumerate() {
                            let fg = affine(
                                src,
                                inv,
                                f64::from(x) + origin[0],
                                f64::from(y) + origin[1],
                                linear,
                                alpha,
                            )?;
                            if let Some(row) = &mut saved {
                                row[i] = fg;
                            }
                            *dst = paint.texture(*dst, fg, clip.map_or(255, |m| m[i]));
                        }
                        continue;
                    }
                    let ys = Axis::at(f64::from(y) + origin[1], sy, ty, src.height, mh, linear)?;
                    if ys.count == 0 {
                        continue;
                    }
                    // A solid source also benefits from uniform intermediate
                    // mask values. Bound the extra scan for narrow tiles.
                    let mut mask = mask;
                    let mut constant = None;
                    if let Some(m) = mask
                        && m.width <= r.width().saturating_mul(4)
                    {
                        let top = mask_row(m, ys.taps[0]);
                        let value = top[0];
                        if (value == 0 || value == 255 || solid.is_some() && whole_columns)
                            && uniform(top, value)
                            && (ys.count == 1
                                || ys.taps[0].mask == ys.taps[1].mask
                                || uniform(mask_row(m, ys.taps[1]), value))
                        {
                            if value == 0 {
                                continue;
                            }
                            if solid.is_none() {
                                mask = None;
                            } else if whole_columns {
                                constant = Some(u16::from(value) * 2 * ys.count as u16);
                            }
                        }
                    }
                    let Some((dest, clip)) = target.row(r, y) else {
                        continue;
                    };
                    let mut saved = samples.as_mut().map(|bitmap| {
                        let start = r.index(r.l, y) * channels;
                        &mut bitmap[start..start + dest.len() * channels]
                    });
                    if let (Some(color), Some(m)) = (solid, mask) {
                        let opacity = |sum: u16| (f64::from(sum) * alpha * 0.25 + 0.5) as u8;
                        if let Some(sum) = constant {
                            let a = opacity(sum);
                            if let Some(row) = saved {
                                row.fill(a);
                            }
                            paint.constant_mask(dest, clip, color, a);
                        } else {
                            let masks = ys.taps.map(|tap| mask_row(m, tap));
                            let values = cols.iter().enumerate().map(|(i, &xs)| {
                                let a = if xs.count == 0 {
                                    0
                                } else {
                                    opacity(solid_mask(masks, xs, ys.count))
                                };
                                if let Some(row) = &mut saved {
                                    row[i] = a;
                                }
                                a
                            });
                            paint.solid_mask(dest, clip, color, values);
                        }
                        continue;
                    }
                    let rows = ys.taps.map(|v| [row(src, v.first), row(src, v.next)]);
                    let full = linear
                        && mask.is_none()
                        && ys.count == 2
                        && alpha.to_bits() == 1f64.to_bits();
                    if full && !line.is_empty() {
                        let replace = whole_columns
                            && paint.mode == PdfBlendMode::Normal
                            && clip.is_none_or(|m| uniform(m, 255));
                        if replace && let Some(color) = solid_line(rows) {
                            dest.fill(color);
                            if let Some(row) = saved {
                                row.as_chunks_mut::<4>().0.fill(color);
                            }
                            continue;
                        }
                        if !vertical(rows, ys.taps, &mut line) {
                            line.clear();
                        } else if replace && !kernels.is_empty() {
                            // Every source tap and clip byte is now opaque. Normal
                            // source-over replaces the row, including in a group.
                            for ((dst, xs), &kernel) in dest.iter_mut().zip(&cols).zip(&kernels) {
                                *dst = horizontal(&line, xs.taps, kernel)
                                    .unwrap_or_else(|| interior(rows, xs.taps, ys.taps));
                            }
                            if let Some(row) = saved {
                                row.as_chunks_mut::<4>().0.copy_from_slice(dest);
                            }
                            continue;
                        }
                    }
                    for (x, (dst, &xs)) in dest.iter_mut().zip(&cols).enumerate() {
                        if xs.count == 0 {
                            continue;
                        }
                        let fg = if full && xs.count == 2 {
                            if line.is_empty() {
                                interior(rows, xs.taps, ys.taps)
                            } else {
                                let kernel =
                                    kernels.get(x).copied().unwrap_or_else(|| weights(xs.taps));
                                horizontal(&line, xs.taps, kernel)
                                    .unwrap_or_else(|| interior(rows, xs.taps, ys.taps))
                            }
                        } else {
                            let (mut pixel, sum) = sampled(rows, xs, ys, linear, mask);
                            pixel[3] = (sum * alpha * 0.25 + 0.5) as u8;
                            pixel
                        };
                        if let Some(row) = &mut saved {
                            row.as_chunks_mut::<4>().0[x] = fg;
                        }
                        *dst = paint.texture(*dst, fg, clip.map_or(255, |m| m[x]));
                    }
                }
                Ok(())
            },
        )?;
        if let (Some((cache, key)), Some(image)) = (record, samples) {
            cache.remember_image(key, image, solid);
        }
        Ok(true)
    }
}

impl Paint {
    /// A constant opacity only needs one blend when both the backdrop
    /// and the coverage are constant. Keep the original clip otherwise.
    fn constant_mask(self, dest: &mut [Pixel], clip: Option<&[u8]>, color: Pixel, a: u8) {
        if a == 0 {
            return;
        }
        if clip.is_none() {
            if a == 255 && self.mode == PdfBlendMode::Normal {
                dest.fill(color);
                return;
            }
            let bg = dest[0];
            if uniform(dest, bg) {
                let fg = [color[0], color[1], color[2], a];
                dest.fill(self.texture(bg, fg, 255));
                return;
            }
        }
        self.solid_mask(dest, clip, color, std::iter::repeat(a));
    }

    /// Sampled and cached masks share the same run of equal blends.
    fn solid_mask(
        self,
        dest: &mut [Pixel],
        clip: Option<&[u8]>,
        color: Pixel,
        values: impl Iterator<Item = u8>,
    ) {
        let mut last = None;
        for (x, (dst, a)) in dest.iter_mut().zip(values).enumerate() {
            if a == 0 {
                continue;
            }
            let coverage = clip.map_or(255, |m| m[x]);
            let key = (*dst, a, coverage);
            if let Some((previous, result)) = last
                && previous == key
            {
                *dst = result;
                continue;
            }
            let fg = [color[0], color[1], color[2], a];
            *dst = self.texture(*dst, fg, coverage);
            last = Some((key, *dst));
        }
    }

    #[inline]
    fn texture(self, bg: Pixel, mut fg: Pixel, clip: u8) -> Pixel {
        fg[3] = (u16::from(fg[3]) * u16::from(clip) / 255) as u8;
        self.over(bg, fg, || rgb(fg))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Paint, PdfBlendMode, Tap, horizontal, interior, solid_line, uniform, vertical, weights,
    };

    #[test]
    fn a_uniform_line_requires_every_texel_in_all_four_rows() {
        let value = [15, 96, 80, 255];
        let row = [value; 35];
        assert_eq!(solid_line([[&row, &row]; 2]), Some(value));
        for xpos in [0, 5, 16, 17, 33, 34] {
            let mut changed = row;
            changed[xpos][3] -= 1;
            for y in 0..4 {
                let mut rows: [[&[_]; 2]; 2] = [[&row, &row]; 2];
                rows[y / 2][y % 2] = &changed;
                assert!(solid_line(rows).is_none());
            }
        }
        let translucent = [[8, 8, 8, 254]; 35];
        assert!(solid_line([[&translucent, &translucent]; 2]).is_none());
    }

    #[test]
    fn uniform_mask_rows_respect_partial_opacity_clips_and_short_tails() {
        let color = [31, 109, 205, 255];
        let coverage: [u8; 35] = std::array::from_fn(|i| (i * 37) as u8);
        let mut backdrop = [[25, 66, 91, 143]; 35];
        for different in [false, true] {
            if different {
                backdrop[34][1] = 3;
            }
            assert_eq!(uniform(&backdrop, backdrop[0]), !different);
            for mode in [PdfBlendMode::Normal, PdfBlendMode::Multiply] {
                let paint = Paint {
                    mode,
                    isolated: false,
                    display: false,
                };
                for clip in [None, Some(coverage.as_slice())] {
                    for alpha in [0, 1, 93, 127, 254, 255] {
                        let mut dest = backdrop;
                        paint.constant_mask(&mut dest, clip, color, alpha);
                        for (i, &pixel) in dest.iter().enumerate() {
                            let fg = [color[0], color[1], color[2], alpha];
                            let expected =
                                paint.texture(backdrop[i], fg, clip.map_or(255, |m| m[i]));
                            assert_eq!(pixel, expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn half_byte_guard_rechecks_every_channel_in_original_precision() {
        let pair = |fraction| {
            [Tap {
                first: 0,
                next: 1,
                fraction,
                mask: 0,
            }; 2]
        };
        for channel in 0..3 {
            let mut pixels = [[1, 94, 254, 255]; 2];
            pixels[1][channel] += 1;
            let rows = [[pixels.as_slice(); 2]; 2];
            let mut line = [[0.; 4]; 2];
            let y = pair(0.25);
            assert!(vertical(rows, y, &mut line));
            for delta in [-0.003f64, -0.001, -1e-9, 0., 1e-9, 0.001, 0.003] {
                let x = pair(0.5 + delta);
                let sample = horizontal(&line, x, weights(x));
                assert_eq!(sample.is_none(), delta.abs() < 0.002);
                let expected = pixels[usize::from(delta >= 0.)];
                assert_eq!(sample.unwrap_or_else(|| interior(rows, x, y)), expected);
            }
        }
    }
}
