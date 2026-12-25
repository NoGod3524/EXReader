// SPDX-License-Identifier: MIT
//! PDF interpreter to synchronous host primitives. Callback payloads are
//! borrowed only for the call. Once a primitive fails, unwind active groups
//! with commit=0 and restore clipping before reporting the first failure.
use crate::{
    fixed::Sink,
    raw::*,
    support::{array_ptr, callback},
};
use exreader_core::{
    bitmap::Bitmap,
    error::{Control, Error, Limits, Result, check_cancelled},
};
use exreader_reflow::graphics::{Canvas, CanvasConfig};
use hayro_interpret::{
    self as hi, BlendMode, ClipPath, Device, DrawMode, DrawProps, FillRule, Image, ImageData,
    ImageDrawProps, Paint, SoftMask,
    font::{Glyph, GlyphRun},
    kurbo::{Affine, BezPath, Cap, Join, PathEl, Point},
};
fn rule(r: FillRule) -> exr_fill_rule {
    match r {
        FillRule::NonZero => EXR_FILL_NONZERO,
        FillRule::EvenOdd => EXR_FILL_EVENODD,
    }
}
fn segments(path: &BezPath) -> Result<Vec<exr_path_segment>> {
    if path.elements().len() > Limits::MAX_ITEMS {
        return Err(Error::limit("PDF path exceeds segment limit"));
    }
    let z = Point::ZERO;
    Ok(path
        .elements()
        .iter()
        .map(|el| {
            let (verb, points) = match *el {
                PathEl::MoveTo(p) => (EXR_PATH_MOVE, [p, z, z]),
                PathEl::LineTo(p) => (EXR_PATH_LINE, [p, z, z]),
                PathEl::QuadTo(a, b) => (EXR_PATH_QUAD, [a, b, z]),
                PathEl::CurveTo(a, b, c) => (EXR_PATH_CUBIC, [a, b, c]),
                PathEl::ClosePath => (EXR_PATH_CLOSE, [z; 3]),
            };
            exr_path_segment {
                verb,
                points: points.map(|p| exr_path_point { x: p.x, y: p.y }),
            }
        })
        .collect())
}
fn bitmap(b: &mut Bitmap) -> exr_bitmap {
    exr_bitmap {
        width: b.width,
        height: b.height,
        stride: b.stride,
        channels: b.channels,
        pixels: b.pixels.as_mut_ptr(),
    }
}
fn invoke(f: impl FnOnce(&mut exr_error) -> exr_status) -> Result<()> {
    let mut e = exr_error::default();
    callback(f(&mut e), &e)
}
pub(crate) struct Commands<'a> {
    sink: exr_draw_sink_ex,
    control: Option<&'a Control<'a>>,
    failure: Option<Error>,
    clips: Vec<bool>,
    groups: Vec<(bool, bool)>,
    depth: usize,
    scratch: usize,
}
impl<'a> Commands<'a> {
    pub(crate) fn new(sink: Sink<'_>, control: Option<&'a Control<'a>>) -> Self {
        let sink = match sink {
            Sink::Base(b) => exr_draw_sink_ex {
                base: *b,
                ..Default::default()
            },
            Sink::Extended(e) => *e,
        };
        Self {
            sink,
            control,
            failure: None,
            clips: Vec::new(),
            groups: Vec::new(),
            depth: 0,
            scratch: 0,
        }
    }
    fn run(&mut self, f: impl FnOnce(&mut Self) -> Result<()>) {
        if self.failure.is_none() {
            self.failure = check_cancelled(self.control).and_then(|()| f(self)).err()
        }
    }
    fn cleanup(&mut self, result: Result<()>) {
        if self.failure.is_none() {
            self.failure = result.err()
        }
    }
    pub(crate) fn finish(mut self) -> Result<()> {
        if self.failure.is_none() && !(self.groups.is_empty() && self.clips.is_empty()) {
            self.failure = Some(Error::format("Unbalanced PDF drawing scopes"))
        }
        while !self.groups.is_empty() {
            self.pop_transparency_group()
        }
        while !self.clips.is_empty() {
            self.pop_clip()
        }
        if let Some(e) = self.failure {
            Err(e)
        } else {
            check_cancelled(self.control)
        }
    }
    fn state(&self, op: exr_draw_state) -> Result<()> {
        let Some(f) = self.sink.base.state else {
            return Ok(());
        };
        // SAFETY: a live sink retains its context through all synchronous commands.
        invoke(|e| unsafe { f(self.sink.base.context, op, e) })
    }
    fn blend(&self, mode: BlendMode) -> Result<()> {
        if let Some(f) = self.sink.blend {
            // SAFETY: host-supplied live context and a writable temporary error record.
            invoke(|e| unsafe { f(self.sink.base.context, mode as exr_blend_mode, e) })
        } else if mode == BlendMode::Normal {
            Ok(())
        } else {
            Err(Error::format("Draw sink lacks blend support"))
        }
    }
    fn mask(&self, mask: &SoftMask<'_>) -> Result<()> {
        let context = self.sink.base.context;
        let extent = self
            .sink
            .extent
            .ok_or_else(|| Error::format("Mask needs sink extent"))?;
        let set = self
            .sink
            .soft_mask
            .ok_or_else(|| Error::format("Draw sink lacks soft masks"))?;
        let (mut w, mut h) = (0, 0);
        // SAFETY: the callback fills exclusive stack-local scalar outputs.
        invoke(|e| unsafe { extent(context, &mut w, &mut h, e) })?;
        let pixels = (w as usize).saturating_mul(h as usize);
        if self.depth >= 16
            || self.scratch.saturating_add(pixels.saturating_mul(5)) > Limits::MAX_BITMAP_BYTES
        {
            return Err(Error::limit("Nested PDF mask exceeds budget"));
        }
        let lum = matches!(mask.mask_type(), hi::MaskType::Luminosity);
        let background = if lum {
            u32::from_be_bytes(mask.background_color().to_rgba().to_rgba8())
        } else {
            0
        };
        let mut canvas = Canvas::create_with_control(
            &CanvasConfig {
                width: w,
                height: h,
                background,
                channels: 4,
                mask_budget: 0,
            },
            self.control,
        )?;
        crate::draw::with_sink(&mut canvas, |sink| {
            let mut child = Self::new(Sink::Extended(sink), self.control);
            child.depth = self.depth + 1;
            child.scratch = self.scratch + pixels * 5;
            mask.interpret(&mut child);
            child.finish()
        })?;
        let b = canvas.take()?;
        let mut data = b
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                if lum {
                    ((u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114 + 500)
                        / 1000) as u8
                } else {
                    p[3]
                }
            })
            .collect::<Vec<_>>();
        if let Some(transfer) = mask.transfer_function() {
            transfer.apply_to(&mut data)
        }
        // SAFETY: the contiguous w*h mask buffer remains alive throughout the callback.
        invoke(|e| unsafe { set(context, data.as_ptr(), w as usize, h as usize, e) })
    }
    fn painted(&self, mask: Option<&SoftMask<'_>>, f: impl FnOnce() -> Result<()>) -> Result<()> {
        if let Some(mask) = mask {
            self.state(EXR_DRAW_SAVE)?;
            let result = self.mask(mask).and_then(|()| f());
            result.and(self.state(EXR_DRAW_RESTORE))
        } else {
            f()
        }
    }
    fn path(&self, path: &BezPath, props: DrawProps<'_>, mode: &DrawMode) -> Result<()> {
        if path.elements().is_empty() || matches!(mode, DrawMode::Invisible) {
            return Ok(());
        }
        let base = self.sink.base;
        if base.path.is_none() && self.sink.path_cmyk.is_none() {
            return Ok(());
        }
        let Paint::Color(ref color) = props.paint else {
            return self.pattern(path, &props, mode);
        };
        let rgba = u32::from_be_bytes(color.to_rgba().to_rgba8());
        let mut style = exr_draw_style {
            fill: rgba,
            stroke: rgba,
            line: exr_path_stroke {
                width: 1.,
                miter_limit: 10.,
                cap: EXR_CAP_BUTT,
                join: EXR_JOIN_MITER,
            },
            ..Default::default()
        };
        if let DrawMode::Fill(fill) | DrawMode::FillAndStroke(fill, _) = mode {
            style.rule = rule(*fill);
            style.flags |= EXR_DRAW_FILL as u32;
        }
        let dashes;
        if let DrawMode::Stroke(s) | DrawMode::FillAndStroke(_, s) = mode {
            style.flags |= EXR_DRAW_STROKE as u32;
            style.line = exr_path_stroke {
                width: s.line_width.into(),
                miter_limit: s.miter_limit.into(),
                cap: match s.line_cap {
                    Cap::Butt => EXR_CAP_BUTT,
                    Cap::Round => EXR_CAP_ROUND,
                    Cap::Square => EXR_CAP_SQUARE,
                },
                join: match s.line_join {
                    Join::Round => EXR_JOIN_ROUND,
                    Join::Bevel => EXR_JOIN_BEVEL,
                    Join::Miter => EXR_JOIN_MITER,
                },
            };
            dashes = s
                .dash_array
                .iter()
                .copied()
                .map(f64::from)
                .collect::<Vec<_>>();
            style.dashes = array_ptr(&dashes);
            style.dash_count = dashes.len();
            style.dash_phase = s.dash_offset.into();
        }
        let m = props.transform.as_coeffs();
        if style.flags & EXR_DRAW_STROKE as u32 != 0 {
            style.stroke_matrix = m.as_ptr();
        }
        let transformed = props.transform * path;
        let items = segments(&transformed)?;
        let identity = Affine::IDENTITY.as_coeffs();
        self.painted(props.soft_mask.as_ref(), || {
            self.blend(props.blend_mode)?;
            if let (Some(f), [c, m_ink, y, k]) = (self.sink.path_cmyk, color.components()) {
                let inks = [*c, *m_ink, *y, *k].map(f64::from);
                // SAFETY: the path, style, dash, matrix and ink arrays outlive this call.
                return invoke(|e| unsafe {
                    f(
                        base.context,
                        items.as_ptr(),
                        items.len(),
                        identity.as_ptr(),
                        &style,
                        inks.as_ptr(),
                        inks.as_ptr(),
                        e,
                    )
                });
            }
            if let Some(f) = base.path {
                // SAFETY: all temporary path/style storage remains live until return.
                invoke(|e| unsafe {
                    f(
                        base.context,
                        items.as_ptr(),
                        items.len(),
                        identity.as_ptr(),
                        &style,
                        e,
                    )
                })?;
            }
            Ok(())
        })
    }
    pub(crate) fn wants_image(&self) -> bool {
        self.sink.base.image.is_some()
    }
    pub(crate) fn bitmap(&self, mut b: Bitmap, m: [f64; 6]) -> Result<()> {
        let layer = exr_image_layer {
            bitmap: bitmap(&mut b),
            ..Default::default()
        };
        self.image(&layer, m)
    }
    fn image(&self, layer: &exr_image_layer, m: [f64; 6]) -> Result<()> {
        if let Some(f) = self.sink.base.image {
            // SAFETY: the caller keeps all image layers, pixels and mask storage live.
            invoke(|e| unsafe { f(self.sink.base.context, layer, m.as_ptr(), 1., e) })?;
        }
        Ok(())
    }
    fn raster(&self, image: Image<'_, '_>, props: &ImageDrawProps<'_>) -> Result<()> {
        if !self.wants_image() {
            return Ok(());
        }
        let pixels = (image.width() as usize).saturating_mul(image.height() as usize);
        if pixels > Limits::MAX_BITMAP_BYTES / 4 {
            return Err(Error::limit("PDF image exceeds pixel budget"));
        }
        self.blend(props.blend_mode)?;
        let mut result = Err(Error::format("Failed to decode PDF image"));
        match image {
            Image::Raster(im) => im.with_rgba(
                |data, alpha| {
                    result = (|| {
                        let interpolate = data.interpolate();
                        let mut b = match data {
                            ImageData::Luma(v) => {
                                Bitmap::from_raw(v.width, v.height, v.width, 1, v.data)?
                            }
                            ImageData::Rgb(v) => {
                                let bytes = v
                                    .data
                                    .as_chunks::<3>()
                                    .0
                                    .iter()
                                    .flat_map(|p| [p[0], p[1], p[2], 255])
                                    .collect();
                                Bitmap::from_raw(v.width, v.height, v.width * 4, 4, bytes)?
                            }
                        };
                        let mut layer = exr_image_layer {
                            bitmap: bitmap(&mut b),
                            interpolate: interpolate.into(),
                            ..Default::default()
                        };
                        let mut mask;
                        let mut gray;
                        if let Some(a) = alpha {
                            gray = Bitmap::from_raw(a.width, a.height, a.width, 1, a.data)?;
                            mask = exr_image_layer {
                                bitmap: bitmap(&mut gray),
                                interpolate: a.interpolate.into(),
                                mask_mode: EXR_MASK_GRAY as u32,
                                ..Default::default()
                            };
                            layer.mask = &raw mut mask;
                        }
                        self.image(&layer, props.transform.as_coeffs())
                    })()
                },
                None,
            ),
            Image::Stencil(im) => im.with_stencil(
                |v, paint| {
                    result = (|| {
                        let Paint::Color(c) = paint else {
                            return Err(Error::unsupported("Pattern stencil paint"));
                        };
                        let [r, g, b, a] = c.to_rgba().to_rgba8();
                        let pixels = v
                            .data
                            .into_iter()
                            .flat_map(|p| {
                                [r, g, b, ((u16::from(p) * u16::from(a) + 127) / 255) as u8]
                            })
                            .collect();
                        self.bitmap(
                            Bitmap::from_raw(v.width, v.height, v.width * 4, 4, pixels)?,
                            props.transform.as_coeffs(),
                        )
                    })()
                },
                None,
            ),
        }
        result
    }
}

impl<'pdf> Device<'pdf> for Commands<'_> {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'pdf>, mode: &DrawMode) {
        self.run(|s| s.path(path, props, mode))
    }
    fn draw_glyph_run(
        &mut self,
        run: &GlyphRun<'_, 'pdf>,
        props: DrawProps<'pdf>,
        mode: &DrawMode,
    ) {
        if matches!(mode, DrawMode::Invisible) {
            return;
        }
        for glyph in run.glyphs() {
            if self.failure.is_some() {
                break;
            }
            match &**glyph {
                Glyph::Outline(g) => {
                    let mut p = props.clone();
                    p.transform *= glyph.transform();
                    self.draw_path(&g.outline(), p, mode);
                }
                Glyph::Type3(g) => {
                    g.interpret(self, props.transform, glyph.transform(), &props.paint)
                }
            }
        }
    }
    fn draw_image(&mut self, image: Image<'pdf, '_>, props: ImageDrawProps<'pdf>) {
        self.run(|s| s.painted(props.soft_mask.as_ref(), || s.raster(image, &props)))
    }
    fn push_clip_path(&mut self, path: &ClipPath) {
        self.clips.push(false);
        self.run(|s| {
            let base = s.sink.base;
            if base.state.is_some() {
                s.state(EXR_DRAW_SAVE)?;
                if let Some(saved) = s.clips.last_mut() {
                    *saved = true;
                }
            }
            let Some(f) = base.clip else { return Ok(()) };
            let items = segments(&path.path)?;
            // SAFETY: the device-space path and identity matrix are borrowed for this call.
            invoke(|e| unsafe {
                f(
                    base.context,
                    array_ptr(&items),
                    items.len(),
                    Affine::IDENTITY.as_coeffs().as_ptr(),
                    rule(path.fill),
                    0,
                    e,
                )
            })
        })
    }
    fn pop_clip(&mut self) {
        if self.clips.pop() == Some(true) {
            self.cleanup(self.state(EXR_DRAW_RESTORE))
        }
    }
    fn push_transparency_group(
        &mut self,
        opacity: f32,
        mask: Option<SoftMask<'pdf>>,
        mode: BlendMode,
        isolated: bool,
        knockout: bool,
    ) {
        self.groups.push((false, false));
        self.run(|s| {
            let mut flags = 0;
            if isolated {
                flags |= EXR_GROUP_ISOLATED
            }
            if knockout {
                flags |= EXR_GROUP_KNOCKOUT
            }
            let ctx = s.sink.base.context;
            if let Some(mask) = mask {
                s.state(EXR_DRAW_SAVE)?;
                s.groups.last_mut().unwrap().1 = true;
                s.mask(&mask)?;
            }
            if let Some(f) = s.sink.begin_group {
                // SAFETY: group callbacks share the base sink's live context.
                invoke(|e| unsafe { f(ctx, opacity.into(), mode as exr_blend_mode, flags, e) })?;
            } else if let Some(f) = s.sink.begin_layer {
                if knockout {
                    return Err(Error::format("Draw sink cannot paint knockout groups"));
                }
                // SAFETY: layer callbacks share the base sink's live context.
                invoke(|e| unsafe { f(ctx, opacity.into(), mode as exr_blend_mode, e) })?;
            } else if opacity == 1. && mode == BlendMode::Normal && !knockout {
                return Ok(());
            } else {
                return Err(Error::format("Draw sink lacks transparency groups"));
            }
            s.groups.last_mut().unwrap().0 = true;
            Ok(())
        })
    }
    fn pop_transparency_group(&mut self) {
        if let Some((open, saved)) = self.groups.pop() {
            if open && let Some(f) = self.sink.end_layer {
                // SAFETY: every opened layer receives a matching close, even on failure.
                let result = invoke(|e| unsafe {
                    f(self.sink.base.context, self.failure.is_none().into(), e)
                });
                self.cleanup(result)
            }
            if saved {
                self.cleanup(self.state(EXR_DRAW_RESTORE))
            }
        }
    }
}
use hi::{
    kurbo::Shape,
    pattern::{Pattern, ShadingPattern},
    shading::ShadingType,
};
impl Commands<'_> {
    fn pattern(&self, path: &BezPath, props: &DrawProps<'_>, mode: &DrawMode) -> Result<()> {
        let Paint::Pattern(pat) = &props.paint else {
            unreachable!()
        };
        let DrawMode::Fill(fill) = mode else {
            return Err(Error::unsupported("Pattern strokes need raster output"));
        };
        let base = self.sink.base;
        let clip = base
            .clip
            .ok_or_else(|| Error::format("Pattern requires a clip sink"))?;
        let shape = segments(path)?;
        self.painted(props.soft_mask.as_ref(), || {
            self.state(EXR_DRAW_SAVE)?;
            let result = (|| {
                // SAFETY: clip storage and transform remain valid throughout the callback.
                invoke(|e| unsafe {
                    clip(
                        base.context,
                        array_ptr(&shape),
                        shape.len(),
                        props.transform.as_coeffs().as_ptr(),
                        rule(*fill),
                        0,
                        e,
                    )
                })?;
                self.blend(props.blend_mode)?;
                match &**pat {
                    Pattern::Shading(p) => self.shading(p),
                    Pattern::Tiling(p) => {
                        let area = p
                            .matrix
                            .inverse()
                            .transform_rect_bbox((props.transform * path).bounding_box());
                        let (dx, dy) = (f64::from(p.x_step).abs(), f64::from(p.y_step).abs());
                        if !area.is_finite() || dx == 0. || dy == 0. || self.depth >= 16 {
                            return Err(Error::limit("Invalid pattern extent"));
                        }
                        let x0 = ((area.x0 - p.bbox.x1) / dx).floor() as i64;
                        let x1 = ((area.x1 - p.bbox.x0) / dx).ceil() as i64;
                        let y0 = ((area.y0 - p.bbox.y1) / dy).floor() as i64;
                        let y1 = ((area.y1 - p.bbox.y0) / dy).ceil() as i64;
                        if x1.saturating_sub(x0).saturating_mul(y1.saturating_sub(y0)) > 65536 {
                            return Err(Error::limit("Tiling cell limit exceeded"));
                        }
                        let mut child = Self::new(Sink::Extended(&self.sink), self.control);
                        child.depth = self.depth + 1;
                        for y in y0..y1 {
                            for x in x0..x1 {
                                check_cancelled(self.control)?;
                                let t =
                                    p.matrix * Affine::translate((x as f64 * dx, y as f64 * dy));
                                child.push_clip_path(&ClipPath {
                                    path: t * p.bbox.to_path(0.1),
                                    fill: FillRule::NonZero,
                                });
                                let result = p.interpret(&mut child, t);
                                child.pop_clip();
                                if child.failure.is_some() {
                                    return child.finish();
                                }
                                result.ok_or_else(|| Error::format("Malformed tiling pattern"))?;
                            }
                        }
                        child.finish()
                    }
                }
            })();
            result.and(self.state(EXR_DRAW_RESTORE))
        })
    }
    fn shading(&self, p: &ShadingPattern) -> Result<()> {
        let extent = self
            .sink
            .extent
            .ok_or_else(|| Error::format("Shading needs a sink extent"))?;
        let (mut w, mut h) = (0, 0);
        // SAFETY: the sink fills initialized width and height slots synchronously.
        invoke(|e| unsafe { extent(self.sink.base.context, &mut w, &mut h, e) })?;
        let mut b = Bitmap::filled(w, h, exreader_core::bitmap::PixelFormat::Rgba8, 0)?;
        let inv = p.matrix.inverse();
        if !inv.is_finite() {
            return Err(Error::format("Singular shading transform"));
        }
        for (y, row) in b.pixels.chunks_exact_mut(b.stride as usize).enumerate() {
            check_cancelled(self.control)?;
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let pt = inv * Point::new(x as f64 + 0.5, y as f64 + 0.5);
                if let Some(color) = sample(p, pt)? {
                    pixel.copy_from_slice(&color)
                }
            }
        }
        if let Some(f) = self.sink.shading {
            // SAFETY: the contiguous shading raster is borrowed only for this callback.
            invoke(|e| unsafe {
                f(
                    self.sink.base.context,
                    &bitmap(&mut b),
                    Affine::IDENTITY.as_coeffs().as_ptr(),
                    e,
                )
            })
        } else if self.wants_image() {
            self.bitmap(b, Affine::IDENTITY.as_coeffs())
        } else {
            Err(Error::format("Missing shading callback"))
        }
    }
}
fn distance(coords: [f32; 6], axial: bool, point: Point, extend: [bool; 2]) -> Option<f32> {
    let [x, y, a, b, c, d] = coords.map(f64::from);
    let (u, v) = (point.x - x, point.y - y);
    let allowed = |t: f64| t.is_finite() && (t >= 0. || extend[0]) && (t <= 1. || extend[1]);
    let t = if axial {
        let (dx, dy) = (a - x, b - y);
        (dx * u + dy * v) / (dx * dx + dy * dy)
    } else {
        let (dx, dy, dr) = (b - x, c - y, d - a);
        let aa = dx * dx + dy * dy - dr * dr;
        let bb = dx * u + dy * v + dr * a;
        let cc = u * u + v * v - a * a;
        let roots = if aa.abs() < 1e-12 {
            [cc / (2. * bb); 2]
        } else {
            let delta = (bb * bb - aa * cc).sqrt();
            [(bb + delta) / aa, (bb - delta) / aa]
        };
        roots
            .into_iter()
            .filter(|&t| allowed(t) && a + t * dr >= 0.)
            .max_by(f64::total_cmp)?
    };
    allowed(t).then_some(t.clamp(0., 1.) as f32)
}
fn sample(p: &ShadingPattern, pt: Point) -> Result<Option<[u8; 4]>> {
    let shading = &p.shading;
    let n = usize::from(shading.color_space.num_components());
    let mut data = [0.; 32];
    let out = data
        .get_mut(..n)
        .ok_or_else(|| Error::limit("Too many shading components"))?;
    let valid = match &*shading.shading_type {
        ShadingType::FunctionBased {
            domain,
            matrix,
            function,
        } => {
            let point = matrix.inverse() * pt;
            let [x, y] = [point.x as f32, point.y as f32];
            if x < domain[0] || x > domain[1] || y < domain[2] || y > domain[3] {
                None
            } else {
                function.eval(&[x, y], out)
            }
        }
        ShadingType::RadialAxial {
            coords,
            domain,
            function,
            extend,
            axial,
        } => distance(*coords, *axial, pt, *extend)
            .and_then(|t| function.eval(&[domain[0] + t * (domain[1] - domain[0])], out)),
        _ => {
            return Err(Error::unsupported(
                "Mesh shading needs the PDF raster renderer",
            ));
        }
    };
    let components = if valid.is_some() {
        out as &[f32]
    } else if let Some(c) = &shading.background {
        c.as_slice()
    } else {
        return Ok(None);
    };
    let mut color = shading.color_space.to_rgba(components, p.opacity);
    if let Some(tf) = &p.transfer_function {
        color = tf.apply(&color)
    }
    Ok(Some(color.to_rgba8()))
}
