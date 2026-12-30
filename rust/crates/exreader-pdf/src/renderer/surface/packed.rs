// SPDX-License-Identifier: MIT

//! Spans of straight RGBA on the page or an isolated RGB layer. The common
//! normal blend stays in bytes. Keep the scalar compositing order for
//! other blend functions.

use super::{
    Bounds, Buffer, Element, GROUP_RGB, Layer, PdfBlendMode, PdfCanvas, State, byte, rgb, unit,
};
use exreader_core::error::{Result, check_cancelled};

mod image;
#[cfg(test)]
mod tests;

type Pixel = [u8; 4];

/// Place the completed isolated page over its original paper, before
/// drawing annotation appearances. Return the number of shape-bearing
/// pixels for the same work charge as an ordinary group commit.
pub(super) fn finish_page(bitmap: &mut super::Bitmap, paper: Pixel) -> usize {
    let mut active = 0;
    let rows = bitmap
        .pixels
        .as_chunks_mut::<4>()
        .0
        .chunks_exact_mut(bitmap.width as usize);
    for row in rows {
        if row[0][3] == 255 && row.iter().all(|p| p[3] == 255) {
            active += row.len();
        } else if row[0][3] == 0 && row.iter().all(|p| p[3] == 0) {
            row.fill(paper);
        } else {
            for pixel in row {
                if pixel[3] == 0 {
                    *pixel = paper;
                } else {
                    active += 1;
                    if pixel[3] != 255 && paper[3] != 0 {
                        *pixel = if paper[3] == 255 {
                            opaque(*pixel, paper, false)
                        } else {
                            translucent(*pixel, paper)
                        };
                    }
                }
            }
        }
    }
    active
}

/// A fully covered RGBA pixel over an opaque background has an odd
/// denominator (255), so its rounded value never depends on a half tie.
#[inline]
fn opaque(fg: Pixel, bg: Pixel, display: bool) -> Pixel {
    let a = u32::from(fg[3]);
    let channel = |i: usize| {
        let s = u32::from(fg[i]);
        let d = u32::from(bg[i]);
        if display {
            let sum = ((s * (a + 1)) >> 8) + ((d * (256 - a)) >> 8);
            sum.max(s.min(d)) as u8
        } else {
            ((s * a + d * (255 - a) + 127) / 255) as u8
        }
    };
    [channel(0), channel(1), channel(2), 255]
}

/// Straight RGBA source-over on a partially transparent destination.
/// Keep the full denominator until the final division. Dividing both
/// opacities by 255 first can make an exact half-byte round down.
#[inline]
pub(super) fn translucent(fg: Pixel, bg: Pixel) -> Pixel {
    let a = u32::from(fg[3]);
    let source = a * 255;
    let retained = u32::from(bg[3]) * (255 - a);
    let total = source + retained;
    let channel = |i: usize| {
        let sum = u32::from(fg[i]) * source + u32::from(bg[i]) * retained;
        ((sum + total / 2) / total) as u8
    };
    [
        channel(0),
        channel(1),
        channel(2),
        ((total + 127) / 255) as u8,
    ]
}

#[derive(Clone, Copy)]
struct Paint {
    isolated: bool,
    mode: PdfBlendMode,
    display: bool,
}

impl Paint {
    /// `color` computes the exact unpremultiplied source in cases where
    /// multiplying by coverage and dividing it back out can affect a tie.
    #[inline]
    fn over(self, bg: Pixel, fg: Pixel, color: impl FnOnce() -> super::Color) -> Pixel {
        if fg[3] == 0 {
            return bg;
        }
        if self.mode == PdfBlendMode::Normal {
            if fg[3] == 255 || bg[3] == 0 {
                return fg;
            }
            if bg[3] == 255 {
                return opaque(fg, bg, self.display);
            }
            return translucent(fg, bg);
        }
        let src = Element {
            color: color(),
            alpha: unit(fg[3]),
            shape: 1.0,
        };
        self.composite(bg, src)
    }

    #[inline]
    fn composite(self, bg: Pixel, mut src: Element) -> Pixel {
        let old = Element::pixel(bg);
        if self.mode != PdfBlendMode::Normal {
            let base = if self.isolated {
                old.over(Element::default(), false)
            } else {
                old
            };
            src.mix(base, self.mode, GROUP_RGB, true);
        }
        let out = src.over(old, false);
        if self.isolated {
            out.over(Element::default(), false).rgba(GROUP_RGB)
        } else {
            out.rgba(GROUP_RGB)
        }
    }
}

struct Target<'a> {
    pixels: &'a mut [Pixel],
    region: Bounds,
    width: u32,
    state: &'a State,
    isolated: bool,
}

impl Target<'_> {
    fn new<'a>(canvas: &'a mut PdfCanvas<'_>) -> Option<Target<'a>> {
        if canvas.state.soft.is_some() {
            return None;
        }
        Self::rgba(canvas)
    }

    fn rgba<'a>(canvas: &'a mut PdfCanvas<'_>) -> Option<Target<'a>> {
        let width = canvas.width();
        let region = canvas.region();
        let isolated = !canvas.layers.is_empty();
        let bitmap = match canvas.layers.last_mut() {
            None if canvas.bitmap.channels == 4 => &mut canvas.bitmap,
            Some(Layer {
                space: GROUP_RGB,
                data: Buffer::Isolated(bitmap, shape),
                ..
            }) if shape.is_empty() => bitmap,
            _ => return None,
        };
        Some(Target {
            pixels: bitmap.pixels.as_chunks_mut::<4>().0,
            state: &canvas.state,
            width,
            region,
            isolated,
        })
    }

    /// No clip means a full row. A span can also exclude the entire row.
    fn row(&mut self, r: Bounds, y: u32) -> Option<(&mut [Pixel], Option<&[u8]>)> {
        let width = r.width() as usize;
        let offset = self.region.index(r.l, y);
        let dest = &mut self.pixels[offset..offset + width];
        let clip = if let Some(span) = &self.state.span {
            let row = span.row(y, self.width)?;
            Some(&row[r.l as usize..r.r as usize])
        } else {
            self.state.clip.as_ref().map(|mask| {
                let at = (y * self.width + r.l) as usize;
                &mask[at..at + width]
            })
        };
        Some((dest, clip))
    }
}

impl PdfCanvas<'_> {
    /// Repeated filtered rows of an axial gradient. Check the worst-case
    /// budget before touching pixels. Partial-budget failures still run
    /// through the general compositor in sample order.
    pub(super) fn packed_ramp(
        &mut self,
        grid: &mut super::PaintGrid<'_>,
        r: Bounds,
        alpha: f64,
    ) -> Result<bool> {
        let cost = 48 + self.blend_cost();
        let masked = self.state.clip.is_some() || self.state.span.is_some();
        let mask_cost = if masked { r.area() } else { 0 };
        if r.area() == 0
            || r.area().saturating_mul(cost).saturating_add(mask_cost)
                > self.work_budget.saturating_sub(self.work)
        {
            return Ok(false);
        }
        let control = self.control;
        let soft = self.state.soft.clone();
        let width = self.width() as usize;
        let Some(mut target) = Target::rgba(self) else {
            return self.float_ramp(grid, r, alpha, cost, mask_cost);
        };
        let paint = Paint {
            isolated: target.isolated,
            mode: target.state.blend,
            display: false,
        };
        let mut active = 0;
        for y in r.rows() {
            check_cancelled(control)?;
            let Some((dest, clip)) = target.row(r, y) else {
                continue;
            };
            let clip = clip.filter(|row| !row.iter().all(|&v| v == 255));
            let first = if let Some(row) = clip {
                let Some(at) = row.iter().position(|v| *v != 0) else {
                    continue;
                };
                at
            } else {
                0
            };
            let sample = grid.filtered(r.l + first as u32, y)?;
            let mut opacity = sample.alpha * alpha;
            let mut soft = soft.as_ref().map(|mask| {
                let at = y as usize * width + r.l as usize;
                &mask[at..at + dest.len()]
            });
            // An axial soft mask often has one value across a row.
            // Keep the same multiplication order as composite_pixel.
            if let Some(mask) = soft
                && mask.iter().all(|&v| v == mask[0])
            {
                opacity = sample.alpha * (alpha * unit(mask[0]));
                soft = None;
            }
            // Only the three low bits enter the page-space Bayer matrix.
            let palette: [Pixel; 8] = std::array::from_fn(|i| {
                let p = grid.quantize(sample, r.l.wrapping_add(i as u32), y);
                [
                    byte(p.color[0]),
                    byte(p.color[1]),
                    byte(p.color[2]),
                    byte(opacity),
                ]
            });
            if soft.is_none() && clip.is_none() {
                active += dest.len();
                if palette[0][3] == 0 {
                    continue;
                }
                if paint.mode == PdfBlendMode::Normal && palette[0][3] == 255 {
                    if palette.iter().all(|&px| px == palette[0]) {
                        dest.fill(palette[0]);
                    } else {
                        for (i, dst) in dest.iter_mut().enumerate() {
                            *dst = palette[i & 7];
                        }
                    }
                } else {
                    for (i, dst) in dest.iter_mut().enumerate() {
                        let fg = palette[i & 7];
                        *dst = paint.over(*dst, fg, || rgb(fg));
                    }
                }
                continue;
            }
            for (i, dst) in dest.iter_mut().enumerate().skip(first) {
                let cov = clip.map_or(255, |row| row[i]);
                if cov == 0 {
                    continue;
                }
                active += 1;
                let mut fg = palette[i & 7];
                // Match composite_pixel's grouping at half-byte ties.
                let a = soft.map_or(opacity, |m| sample.alpha * (alpha * unit(m[i])));
                fg[3] = byte(a * unit(cov));
                *dst = paint.over(*dst, fg, || rgb(fg));
            }
        }
        self.charge(mask_cost + active * cost)?;
        Ok(true)
    }

    /// A luminosity mask can paint an axial gradient into a non-isolated
    /// group. Without dithering a fully covered opaque row replaces
    /// every float pixel, including the group's independent shape plane.
    fn float_ramp(
        &mut self,
        grid: &mut super::PaintGrid<'_>,
        r: Bounds,
        alpha: f64,
        cost: usize,
        mask_cost: usize,
    ) -> Result<bool> {
        if self.state.soft.is_some()
            || self.state.blend != PdfBlendMode::Normal
            || alpha.to_bits() != 1f64.to_bits()
            || grid.phase.is_some()
            || grid.space != GROUP_RGB
            || !matches!(
                self.layers.last().map(|l| &l.data),
                Some(Buffer::Rgb(_) | Buffer::Mask(_))
            )
        {
            return Ok(false);
        }
        let mut active = 0;
        let width = self.width();
        for y in r.rows() {
            self.check()?;
            let clip = if let Some(span) = &self.state.span {
                let Some(line) = span.row(y, width) else {
                    continue;
                };
                Some(&line[r.l as usize..r.r as usize])
            } else {
                self.state.clip.as_ref().map(|m| {
                    let start = (y * width + r.l) as usize;
                    &m[start..start + r.width() as usize]
                })
            };
            let Some(first) = clip.map_or(Some(0), |line| line.iter().position(|&v| v != 0)) else {
                continue;
            };
            let full = clip.is_none_or(|line| line.iter().all(|&v| v == 255));
            let sample = grid.filtered(r.l + first as u32, y)?;
            let p = grid.quantize(sample, r.l, y);
            if full
                && p.alpha.to_bits() == 1f64.to_bits()
                && p.shape.to_bits() == 1f64.to_bits()
                && let Some(layer) = self.layers.last_mut()
            {
                let start = layer.region.index(r.l, y);
                let [red, green, blue, _] = p.color.map(|v| v as f32);
                layer.fill_rgb(start, r.width() as usize, [red, green, blue, 1., 1.]);
                active += r.width() as usize;
            } else {
                for x in r.columns().skip(first) {
                    if !full && self.clip_value(x, y, (y * width + x) as usize) == 0 {
                        continue;
                    }
                    active += 1;
                    self.composite(
                        x,
                        y,
                        p,
                        alpha,
                        PdfBlendMode::Normal,
                        super::Source::SampledPaint,
                    );
                }
            }
        }
        self.charge(mask_cost + cost * active)?;
        Ok(true)
    }

    /// A combined fill and stroke is a single paint operation. Preserve
    /// the unrounded source until both masks have been combined. Reuse
    /// the result only for an identical backdrop and all three coverages.
    pub(super) fn packed_compound(
        &mut self,
        r: Bounds,
        fill: &[u8],
        stroke: &[u8],
        source: impl Fn([u8; 2]) -> Element,
    ) -> Result<bool> {
        let control = self.control;
        let Some(mut target) = Target::new(self) else {
            return Ok(false);
        };
        let paint = Paint {
            mode: target.state.blend,
            isolated: target.isolated,
            display: false,
        };
        let width = r.width() as usize;
        let mut last = None;
        for y in r.rows() {
            check_cancelled(control)?;
            let Some((dest, clip)) = target.row(r, y) else {
                continue;
            };
            let start = r.index(r.l, y);
            let rows = fill[start..start + width]
                .iter()
                .zip(&stroke[start..start + width]);
            for (x, (dst, (&f, &s))) in dest.iter_mut().zip(rows).enumerate() {
                let mask = clip.map_or(255, |row| row[x]);
                if f | s == 0 || mask == 0 {
                    continue;
                }
                let key = (*dst, f, s, mask);
                if let Some((prev, out)) = last
                    && key == prev
                {
                    *dst = out;
                    continue;
                }
                let mut pixel = source([f, s]);
                if pixel.shape <= 0.0 {
                    continue;
                }
                pixel.alpha *= unit(mask);
                // A clipped root paint truncates its alpha, whereas an
                // isolated group retains full precision until commit.
                if !paint.isolated {
                    if mask != 255 {
                        pixel.alpha = (pixel.alpha * 255.0).floor() / 255.0;
                    }
                    if pixel.alpha <= 0.0 {
                        continue;
                    }
                }
                *dst = paint.composite(*dst, pixel);
                last = Some((key, *dst));
            }
        }
        Ok(true)
    }

    /// Single solid fill or stroke. The input coverage and the clip are
    /// multiplied and rounded before applying packed alpha by truncation.
    pub(super) fn packed_path(
        &mut self,
        r: Bounds,
        mask: &[u8],
        color: Pixel,
        fill: bool,
    ) -> Result<bool> {
        let control = self.control;
        let display = color[3] == 255
            && self.tile_origin.is_some()
            && (self.geometric_glyph || self.type1c_glyph || self.display_text);
        let Some(mut target) = Target::new(self) else {
            return Ok(false);
        };
        let mode = target.state.blend;
        let paint = Paint {
            mode,
            isolated: target.isolated,
            display,
        };
        let solid = fill && color[3] == 255 && mode == PdfBlendMode::Normal;
        let mut last = None;
        for (y, coverage) in r.rows().zip(mask.chunks_exact(r.width() as usize)) {
            check_cancelled(control)?;
            let Some((dest, clip)) = target.row(r, y) else {
                continue;
            };
            if solid && clip.is_none() && coverage.iter().all(|&v| v == 255) {
                dest.fill(color);
                continue;
            }
            for (x, (dst, &v)) in dest.iter_mut().zip(coverage).enumerate() {
                if v == 0 {
                    continue;
                }
                let mask = clip.map_or(u16::from(v), |row| {
                    (u16::from(v) * u16::from(row[x]) + 127) / 255
                });
                let a = (mask * u16::from(color[3]) / 255) as u8;
                if a == 0 {
                    continue;
                }
                if mode == PdfBlendMode::Normal && a == 255 {
                    *dst = color;
                    continue;
                }
                // Flat areas repeat the same backdrop and coverage for an
                // entire span, including when the blend mode is non-separable.
                let key = (*dst, v, a);
                if let Some((prev, out)) = last
                    && key == prev
                {
                    *dst = out;
                    continue;
                }
                let fg = [color[0], color[1], color[2], a];
                *dst = paint.over(*dst, fg, || {
                    let alpha = unit(v) * unit(color[3]);
                    if solid {
                        rgb(color)
                    } else {
                        rgb(color).map(|z| z * alpha / alpha)
                    }
                });
                last = Some((key, *dst));
            }
        }
        Ok(true)
    }

    /// A non-isolated RGB group retains floating-point alpha. Quantize
    /// only after compositing. Equal source, coverage and backdrop pixels
    /// within a span can share even non-separable blend computations.
    fn float_group(&mut self, layer: &Layer, cost: usize) -> Result<bool> {
        if layer.isolated {
            return Ok(false);
        }
        let control = self.control;
        let Some(mut target) = Target::new(self) else {
            return Ok(false);
        };
        let r = layer.region;
        let paint = Paint {
            mode: layer.mode,
            isolated: target.isolated,
            display: false,
        };
        let mut active = 0;
        let width = r.width() as usize;
        for (line, y) in r.rows().enumerate() {
            check_cancelled(control)?;
            // A compact mask row represents the same float pixel at
            // every position of its span. Outside it the shape is zero.
            let (row, span) = match &layer.data {
                Buffer::Rgb(data) => (&data[line * width..(line + 1) * width], 0..width),
                Buffer::Mask(rows) => {
                    let run = &rows[line];
                    if run.span.is_empty() {
                        continue;
                    }
                    (std::slice::from_ref(&run.value), run.span.clone())
                }
                _ => return Ok(false),
            };
            let first = row[0];
            if first[4] <= 0. && row.iter().all(|p| p[4] <= 0.) {
                continue;
            }
            let Some((dest, clip)) = target.row(r, y) else {
                active += if row.len() == 1 {
                    span.len()
                } else {
                    row.iter().filter(|p| p[4] > 0.).count()
                };
                continue;
            };
            let dest = &mut dest[span.clone()];
            let clip = clip.map(|mask| &mask[span]);
            if layer.mode == PdfBlendMode::Normal
                && layer.opacity.to_bits() == 1f64.to_bits()
                && first[4] > 0.
                && first[3].to_bits() == 1f32.to_bits()
                && clip.is_none_or(|line| line.iter().all(|&v| v == 255))
                && row
                    .iter()
                    .all(|p| p.map(f32::to_bits) == first.map(f32::to_bits))
            {
                let [red, green, blue] = [first[0], first[1], first[2]].map(|v| byte(f64::from(v)));
                dest.fill([red, green, blue, 255]);
                active += dest.len();
                continue;
            }
            let mut last = None;
            for (i, dst) in dest.iter_mut().enumerate() {
                let p = &row[if row.len() == 1 { 0 } else { i }];
                if p[4] <= 0. {
                    continue;
                }
                active += 1;
                let cov = clip.map_or(255, |mask| mask[i]);
                if cov == 0 {
                    continue;
                }
                let a = f64::from(p[3]) * unit(cov) * layer.opacity;
                if a == 0. {
                    continue;
                }
                let opaque = a.to_bits() == 1f64.to_bits() && layer.mode == PdfBlendMode::Normal;
                let key = (if opaque { [0; 4] } else { *dst }, p.map(f32::to_bits), cov);
                if let Some((prev, pixel)) = last
                    && key == prev
                {
                    *dst = pixel;
                    continue;
                }
                if opaque {
                    let [red, green, blue] = [p[0], p[1], p[2]].map(|v| byte(f64::from(v)));
                    *dst = [red, green, blue, 255];
                } else {
                    let mut src = Layer::float_pixel(*p);
                    src.alpha = a;
                    *dst = paint.composite(*dst, src);
                }
                last = Some((key, *dst));
            }
        }
        self.charge(active * cost)?;
        Ok(true)
    }

    /// Commit an isolated byte-backed group without extracting a floating
    /// shape for each pixel. A separate shape plane denotes an enclosing
    /// knockout group and always uses the general compositor.
    pub(super) fn packed_group(&mut self, layer: &Layer, cost: usize) -> Result<bool> {
        let r = layer.region;
        if layer.space != GROUP_RGB
            || r.area() == 0
            || r.area().saturating_mul(cost) > self.work_budget.saturating_sub(self.work)
        {
            return Ok(false);
        }
        let Buffer::Isolated(bitmap, shape) = &layer.data else {
            return self.float_group(layer, cost);
        };
        if !shape.is_empty() {
            return Ok(false);
        }
        let control = self.control;
        let Some(mut target) = Target::new(self) else {
            return Ok(false);
        };
        let paint = Paint {
            isolated: target.isolated,
            mode: layer.mode,
            display: false,
        };
        let rows = bitmap
            .pixels
            .as_chunks::<4>()
            .0
            .chunks_exact(r.width() as usize);
        let mut active = 0;
        for (y, row) in r.rows().zip(rows) {
            check_cancelled(control)?;
            // Without a separate shape plane, source alpha alone determines
            // the commit charge, before applying the parent's clip or opacity.
            if row[0][3] == 0 && row.iter().all(|p| p[3] == 0) {
                continue;
            }
            let Some((dest, clip)) = target.row(r, y) else {
                active += row.iter().filter(|p| p[3] != 0).count();
                continue;
            };
            if clip.is_none()
                && layer.mode == PdfBlendMode::Normal
                && layer.opacity.to_bits() == 1.0f64.to_bits()
            {
                if row.iter().all(|p| p[3] == 255) {
                    active += row.len();
                    dest.copy_from_slice(row);
                } else {
                    for (dst, &src) in dest.iter_mut().zip(row) {
                        if src[3] == 0 {
                            continue;
                        }
                        active += 1;
                        *dst = paint.over(*dst, src, || rgb(src));
                    }
                }
            } else {
                let mut last = None;
                for (x, (dst, &src)) in dest.iter_mut().zip(row).enumerate() {
                    if src[3] == 0 {
                        continue;
                    }
                    active += 1;
                    let clip = clip.map_or(255, |v| v[x]);
                    let key = (*dst, src, clip);
                    if let Some((prev, out)) = last
                        && key == prev
                    {
                        *dst = out;
                        continue;
                    }
                    let mut fg = src;
                    fg[3] = (f64::from(byte(unit(src[3]) * layer.opacity)) * unit(clip)) as u8;
                    *dst = paint.over(*dst, fg, || rgb(src));
                    last = Some((key, *dst));
                }
            }
        }
        self.charge(active * cost)?;
        Ok(true)
    }
}
