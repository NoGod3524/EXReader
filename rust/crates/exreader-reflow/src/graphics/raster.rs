// Affine coefficients and color channels use their conventional symbols.
#![allow(clippy::many_single_char_names)]
// SPDX-License-Identifier: MIT
use super::*;
use resvg::tiny_skia as sk;

mod fill;
pub(super) use fill::fill_coverage;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Bounds {
    l: u32,
    t: u32,
    r: u32,
    b: u32,
}
impl Bounds {
    pub(super) fn new(l: u32, t: u32, r: u32, b: u32) -> Self {
        if l >= r || t >= b {
            Self::default()
        } else {
            Self { l, t, r, b }
        }
    }
    pub(super) fn full(w: u32, h: u32) -> Self {
        Self::new(0, 0, w, h)
    }
    pub(super) fn is_empty(self) -> bool {
        self.l >= self.r || self.t >= self.b
    }
    pub(super) fn left(self) -> u32 {
        self.l
    }
    pub(super) fn top(self) -> u32 {
        self.t
    }
    pub(super) fn right(self) -> u32 {
        self.r
    }
    pub(super) fn bottom(self) -> u32 {
        self.b
    }
    pub(super) fn crop(self, l: u32, t: u32, r: u32, b: u32) -> Self {
        Self::new(l.max(self.l), t.max(self.t), r.min(self.r), b.min(self.b))
    }
    pub(super) fn union(self, other: Self) -> Self {
        if self.is_empty() {
            other
        } else if other.is_empty() {
            self
        } else {
            Self {
                l: self.l.min(other.l),
                t: self.t.min(other.t),
                r: self.r.max(other.r),
                b: self.b.max(other.b),
            }
        }
    }
    pub(super) fn expand(self, margin: u32, limit: Self) -> Self {
        if self.is_empty() {
            Self::default()
        } else {
            limit.crop(
                self.l.saturating_sub(margin),
                self.t.saturating_sub(margin),
                self.r.saturating_add(margin),
                self.b.saturating_add(margin),
            )
        }
    }
    pub(super) fn width(self) -> u32 {
        self.r - self.l
    }
    pub(super) fn height(self) -> u32 {
        self.b - self.t
    }
    pub(super) fn area(self) -> usize {
        self.width() as usize * self.height() as usize
    }
    pub(super) fn rows(self) -> std::ops::Range<u32> {
        self.t..self.b
    }
    pub(super) fn columns(self) -> std::ops::Range<u32> {
        self.l..self.r
    }
    pub(super) fn contains(self, x: u32, y: u32) -> bool {
        self.columns().contains(&x) && self.rows().contains(&y)
    }
    pub(super) fn index(self, x: u32, y: u32) -> usize {
        ((y - self.t) * self.width() + x - self.l) as usize
    }
    pub(super) fn transformed_unit(self, m: [f64; 6]) -> Self {
        let p = [(0., 0.), (1., 0.), (0., 1.), (1., 1.)].map(|(x, y)| apply_matrix(m, x, y));
        let xs = p.map(|(x, _)| x);
        let ys = p.map(|(_, y)| y);
        let min = |a: [f64; 4]| a.into_iter().fold(f64::INFINITY, f64::min).floor() as u32;
        let max = |a: [f64; 4]| a.into_iter().fold(f64::NEG_INFINITY, f64::max).ceil() as u32;
        self.crop(min(xs), min(ys), max(xs), max(ys))
    }
}
pub(super) fn inverse(m: [f64; 6]) -> Result<Option<[f64; 6]>> {
    let [a, b, c, d, e, f] = m;
    let det = a * d - b * c;
    if !m.iter().all(|v| v.is_finite()) || !det.is_finite() {
        return Err(Error::argument("Non-finite matrix"));
    }
    if det.abs() < 1e-12 {
        return Ok(None);
    }
    let inv = [d, -b, -c, a, c * f - d * e, b * e - a * f].map(|v| v / det);
    if !inv.iter().all(|v| v.is_finite()) {
        return Err(Error::argument("Matrix overflow"));
    }
    Ok(Some(inv))
}
fn transform(m: [f64; 6]) -> Result<sk::Transform> {
    let [a, b, c, d, e, f] = m.map(|v| v as f32);
    let ts = sk::Transform::from_row(a, b, c, d, e, f);
    if !ts.is_finite() {
        return Err(Error::argument("Invalid path transform"));
    }
    Ok(ts)
}
fn stroke_path(
    mut path: sk::Path,
    style: &DrawStyle,
    matrix: [f64; 6],
) -> Result<Option<sk::Path>> {
    let line = style.line;
    if !line.width.is_finite()
        || line.width < 0.
        || !line.miter_limit.is_finite()
        || line.miter_limit < 1.
        || !style.dash_phase.is_finite()
    {
        return Err(Error::argument("Invalid path stroke"));
    }
    let stroke = transform(style.stroke_matrix.unwrap_or(matrix))?;
    let Some(inv) = stroke.invert() else {
        return Ok(None);
    };
    let Some(local) = path.transform(inv) else {
        return Ok(None);
    };
    path = local;
    let scale = sk::PathStroker::compute_resolution_scale(&stroke);
    if !style.dashes.is_empty() {
        if style.dashes.len() > 4096 {
            return Err(Error::limit("Too many stroke dashes"));
        }
        let mut values = style.dashes.iter().map(|&v| v as f32).collect::<Vec<_>>();
        if values.len() % 2 == 1 {
            values.extend_from_within(..);
        }
        let dash = sk::StrokeDash::new(values, style.dash_phase as f32)
            .ok_or_else(|| Error::argument("Invalid dash pattern"))?;
        let Some(dashed) = path.dash(&dash, scale) else {
            return Ok(None);
        };
        path = dashed;
    }
    let options = sk::Stroke {
        width: if line.width == 0. {
            1. / scale
        } else {
            line.width as f32
        },
        miter_limit: line.miter_limit as f32,
        line_cap: match line.cap {
            LineCap::Butt => sk::LineCap::Butt,
            LineCap::Round => sk::LineCap::Round,
            LineCap::Square => sk::LineCap::Square,
        },
        line_join: match line.join {
            LineJoin::Miter => sk::LineJoin::Miter,
            LineJoin::Round => sk::LineJoin::Round,
            LineJoin::Bevel => sk::LineJoin::Bevel,
        },
        dash: None,
    };
    Ok(path
        .stroke(&options, scale)
        .and_then(|p| p.transform(stroke)))
}

pub(super) fn geometry(
    segments: &[PathSegment],
    matrix: [f64; 6],
    style: Option<&DrawStyle>,
) -> Result<Option<sk::Path>> {
    let ts = transform(matrix)?;
    if segments.len() > 1_048_576 {
        return Err(Error::limit("Path segment budget exceeded"));
    }
    let mut builder = sk::PathBuilder::new();
    for s in segments {
        let [[x, y], [cx, cy], [ex, ey]] = s.points.map(|p| [p.x as f32, p.y as f32]);
        let n = match s.verb {
            PathVerb::Close => 0,
            PathVerb::Move | PathVerb::Line => 1,
            PathVerb::Quad => 2,
            PathVerb::Cubic => 3,
        };
        if s.points[..n]
            .iter()
            .any(|p| !(p.x as f32).is_finite() || !(p.y as f32).is_finite())
        {
            return Err(Error::argument("Invalid path coordinate"));
        }
        match s.verb {
            PathVerb::Move => builder.move_to(x, y),
            PathVerb::Line => builder.line_to(x, y),
            PathVerb::Quad => builder.quad_to(x, y, cx, cy),
            PathVerb::Cubic => builder.cubic_to(x, y, cx, cy, ex, ey),
            PathVerb::Close => builder.close(),
        }
    }
    let Some(path) = builder.finish().and_then(|p| p.transform(ts)) else {
        return Ok(None);
    };
    if let Some(style) = style {
        stroke_path(path, style, matrix)
    } else {
        Ok(Some(path))
    }
}

pub(super) fn drawing_region(r: Bounds, paths: [Option<&sk::Path>; 2]) -> Bounds {
    let mut bbox = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for path in paths.into_iter().flatten() {
        let b = path.bounds();
        bbox[0] = bbox[0].min(b.left());
        bbox[1] = bbox[1].min(b.top());
        bbox[2] = bbox[2].max(b.right());
        bbox[3] = bbox[3].max(b.bottom());
    }
    r.crop(
        bbox[0].floor() as u32,
        bbox[1].floor() as u32,
        bbox[2].ceil() as u32,
        bbox[3].ceil() as u32,
    )
}

pub(super) fn coverage(r: Bounds, path: Option<&sk::Path>, rule: FillRule) -> Result<Vec<u8>> {
    let Some(path) = path else {
        return Ok(vec![0; r.area()]);
    };
    if r.area() == 0 {
        return Ok(Vec::new());
    }
    let mut mask =
        sk::Mask::new(r.width(), r.height()).ok_or_else(|| Error::limit("Path mask too large"))?;
    mask.fill_path(
        path,
        if rule == FillRule::EvenOdd {
            sk::FillRule::EvenOdd
        } else {
            sk::FillRule::Winding
        },
        true,
        sk::Transform::from_translate(-(r.l as f32), -(r.t as f32)),
    );
    Ok(mask.take())
}

/// An axis-aligned clipping rectangle in device coordinates.
#[derive(Copy, Clone)]
pub(super) struct ClipRect {
    // Explicitly returning to the initial point creates a fifth vertex.
    // The general clip converter samples that contour on four scanlines.
    sampled: bool,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl ClipRect {
    // Only truly axis-aligned edges qualify for the rectangular shortcut.
    #[allow(clippy::float_cmp)]
    pub(super) fn from_path(segments: &[PathSegment], matrix: [f64; 6]) -> Option<Self> {
        let segments = match segments {
            [_, _, _, _, e, last] if e.verb == PathVerb::Line && last.verb == PathVerb::Close => {
                // Outline pens can emit the final edge explicitly before Close.
                &segments[..5]
            }
            _ => segments,
        };
        if segments.len() != 5
            || segments[0].verb != PathVerb::Move
            || !segments[1..4].iter().all(|s| s.verb == PathVerb::Line)
            || !(segments[4].verb == PathVerb::Close
                || segments[4].verb == PathVerb::Line
                    && segments[4].points[0] == segments[0].points[0])
        {
            return None;
        }
        let pts: [(f64, f64); 4] = std::array::from_fn(|i| {
            let p = segments[i].points[0];
            apply_matrix(matrix, p.x, p.y)
        });
        if !pts.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
            return None;
        }
        let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = pts;
        if !(x0 == x1 && y1 == y2 && x2 == x3 && y3 == y0
            || y0 == y1 && x1 == x2 && y2 == y3 && x3 == x0)
        {
            return None;
        }
        Some(Self {
            sampled: segments[4].verb == PathVerb::Line,
            left: x0.min(x2),
            top: y0.min(y2),
            right: x0.max(x2),
            bottom: y0.max(y2),
        })
    }
    pub(super) fn fill_mask(mut self, region: Bounds) -> Vec<u8> {
        self.sampled = false;
        let mut mask = vec![0; region.area()];
        for y in region.rows() {
            for x in region.columns() {
                mask[region.index(x, y)] = self.at(x, y);
            }
        }
        mask
    }

    /// A rotated or sheared clipping box has at most one interval on a
    /// scanline. Integrate its horizontal spans on four half-open rows.
    pub(super) fn transformed_mask(self, region: Bounds, matrix: [f64; 6]) -> Vec<u8> {
        let corners = [
            (self.left, self.top),
            (self.right, self.top),
            (self.right, self.bottom),
            (self.left, self.bottom),
        ]
        .map(|(x, y)| apply_matrix(matrix, x, y));
        let mut mask = vec![0; region.area()];
        let mut row = vec![0_f32; region.width() as usize];
        for y in region.rows() {
            row.fill(0.);
            for sample in 0..4 {
                let scan = f64::from(y) + 0.125 + 0.25 * f64::from(sample);
                let (mut left, mut right) = (f64::INFINITY, f64::NEG_INFINITY);
                for i in 0..4 {
                    let (x0, y0) = corners[i];
                    let (x1, y1) = corners[(i + 1) % 4];
                    if scan >= y0.min(y1) && scan < y0.max(y1) {
                        let x = x0 + (scan - y0) * (x1 - x0) / (y1 - y0);
                        left = left.min(x);
                        right = right.max(x);
                    }
                }
                for x in (left.floor() as u32).max(region.l)..(right.ceil() as u32).min(region.r) {
                    let start = f64::from(x);
                    row[(x - region.l) as usize] +=
                        (right.min(start + 1.) - left.max(start)) as f32;
                }
            }
            for (x, coverage) in region.columns().zip(&row) {
                mask[region.index(x, y)] = (coverage * 63.75).round() as u8;
            }
        }
        mask
    }
    pub(super) fn spans_region(self, region: Bounds) -> bool {
        !region.is_empty()
            && self.left <= f64::from(region.l) + 0.5 / 255.
            && self.right >= f64::from(region.r) - 0.5 / 255.
    }
    pub(super) fn bounds(self, region: Bounds) -> Bounds {
        region.crop(
            self.left.floor().max(0.0) as u32,
            self.top.floor().max(0.0) as u32,
            self.right.ceil().max(0.0) as u32,
            self.bottom.ceil().max(0.0) as u32,
        )
    }
    pub(super) fn rows_in(self, region: Bounds) -> std::ops::Range<u32> {
        let start = (self.top.floor().max(0.0) as u32).clamp(region.t, region.b);
        let end = (self.bottom.ceil().max(0.0) as u32).clamp(region.t, region.b);
        start..end
    }
    pub(super) fn at(self, x: u32, y: u32) -> u8 {
        let x = f64::from(x);
        let width = (self.right.min(x + 1.) - self.left.max(x)).max(0.);
        let y = f64::from(y);
        if !self.sampled {
            let height = (self.bottom.min(y + 1.0) - self.top.max(y)).max(0.0);
            return (width * height * 255.0).round() as u8;
        }
        // The scan converter adds f32 spans at four sample centres. A
        // single f64 area multiply can fall on the other side of a byte tie.
        let mut covered = 0.0_f32;
        for j in 0..4 {
            let sample = y + 0.125 + 0.25 * f64::from(j);
            if self.top <= sample && sample < self.bottom {
                covered += width as f32;
            }
        }
        (covered * 63.75).round() as u8
    }
}

pub(super) fn validate_layer(mut layer: Option<&ImageLayer>, inks: Option<&Bitmap>) -> Result<()> {
    if let (Some(src), Some(inks)) = (layer, inks)
        && (inks.validate()? != PixelFormat::Rgba8
            || inks.width != src.bitmap.width
            || inks.height != src.bitmap.height
            || src.matte.is_some())
    {
        return Err(Error::argument("Invalid native ink image"));
    }
    let mut depth = 0;
    while let Some(l) = layer {
        l.bitmap.validate()?;
        if l.mask_mode > MASK_ALPHA
            || l.matte
                .is_some_and(|m| m.iter().any(|v| !(0.0..=1.0).contains(v)))
        {
            return Err(Error::argument("Invalid image mask"));
        }
        depth += 1;
        if depth > 16 {
            return Err(Error::limit("Image mask nesting limit exceeded"));
        }
        layer = l.mask.as_deref();
    }
    Ok(())
}

// Interpolation uses premultiplied components. K is an ink, never alpha.
/// Return premultiplied byte-channel sums, intrinsic byte alpha and
/// normalized mask opacity. Keep these units through all four subpixels
/// to avoid rounding between interpolation, mask application and blending.
pub(super) fn sample_layer(
    src: &Bitmap,
    layer: Option<&ImageLayer>,
    inks: Option<&Bitmap>,
    interpolate: bool,
    u: f64,
    v: f64,
) -> ([f64; 4], f64, f64) {
    let axis = |v: f64, n: u32| {
        let s =
            (v * f64::from(n) - if interpolate { 0.5 } else { 0.0 }).clamp(0.0, f64::from(n - 1));
        let i = s as u32;
        let f = if interpolate { s.fract() } else { 0.0 };
        [(i, 1.0 - f), ((i + 1).min(n - 1), f)]
    };
    let mut color = [0.0; 4];
    let mut alpha = 0.0;
    for (y, wy) in axis(v, src.height) {
        for (x, wx) in axis(u, src.width) {
            if wx * wy == 0.0 {
                continue;
            }
            let rgba = src.pixel_rgba(x, y).unwrap_or_default();
            let a = f64::from(rgba[3]) * (wx * wy);
            let pixel = inks
                .and_then(|img| img.pixel_rgba(x, y))
                .unwrap_or([rgba[0], rgba[1], rgba[2], 0]);
            for (component, value) in color.iter_mut().zip(pixel) {
                *component += a * f64::from(value);
            }
            alpha += a;
        }
    }
    let mut mask = 1.0;
    if let Some(l) = layer
        && let Some(m) = l.mask.as_deref()
    {
        let ([red, ..], a, nested) = sample_layer(&m.bitmap, Some(m), None, m.interpolate, u, v);
        mask = if l.mask_mode == MASK_GRAY {
            red / 255.0
        } else {
            a * nested
        } / 255.0;
        if let Some(matte) = l.matte
            && mask > 0.0
            && alpha > 0.0
        {
            for (c, bg) in color.iter_mut().zip(matte) {
                *c = ((*c / alpha - (1.0 - mask) * bg * 255.0) / mask).clamp(0.0, 255.0) * alpha;
            }
        }
        for c in &mut color {
            *c *= mask;
        }
    }
    (color, alpha, mask)
}
