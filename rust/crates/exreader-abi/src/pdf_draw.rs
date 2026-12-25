// SPDX-License-Identifier: MIT
//! PDF renderer output to synchronous host primitives. Callback payloads are
//! borrowed only for the call. The interpreter unwinds saved states and groups
//! after a failure, so scope callbacks keep reaching the host until balanced.
use crate::{
    fixed::Sink,
    raw::*,
    support::{array_ptr, callback, status},
};
use exreader_core::{
    bitmap::{Bitmap, PixelFormat},
    error::{Control, Error, Limits, Result, check_cancelled},
};
use exreader_pdf::renderer::{
    ALPHA_CONSTANT_SHAPE, GROUP_CMYK, GROUP_GRAY, GROUP_ISOLATED, GROUP_KNOCKOUT, GROUP_RGB,
    PdfBlendMode, PdfDevice, PdfDrawState, PdfFillRule, PdfImageLayer, PdfLineCap, PdfLineJoin,
    PdfPaintSource, PdfPathStyle,
};
use hayro_interpret::kurbo::{Affine, BezPath, PathEl, Point};
use std::{ffi::c_void, ptr::null};

/// Side of the bitmap handed to sinks that predate procedural paint.
const GRADIENT_SIZE: u32 = 256;

fn rule(r: PdfFillRule) -> exr_fill_rule {
    match r {
        PdfFillRule::NonZero => EXR_FILL_NONZERO,
        PdfFillRule::EvenOdd => EXR_FILL_EVENODD,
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
/// Read-only view. The sink contract gives hosts no right to modify pixels.
fn bitmap(b: &Bitmap) -> exr_bitmap {
    exr_bitmap {
        width: b.width,
        height: b.height,
        stride: b.stride,
        channels: b.channels,
        pixels: b.pixels.as_ptr().cast_mut(),
    }
}
/// Borrow a layer and its nested masks as linked wire records.
fn with_layer(
    layer: &PdfImageLayer,
    use_layer: &mut dyn FnMut(&exr_image_layer) -> Result<()>,
) -> Result<()> {
    // Public image callbacks require RGBA even for a one-channel soft mask.
    let mut rgba;
    let pixels = if layer.bitmap.channels == 1 {
        rgba = Bitmap::new(layer.bitmap.width, layer.bitmap.height, PixelFormat::Rgba8)?;
        for (dst, row) in rgba.pixels.chunks_exact_mut(rgba.stride as usize).zip(
            layer
                .bitmap
                .pixels
                .chunks_exact(layer.bitmap.stride as usize),
        ) {
            for (p, &v) in dst.as_chunks_mut::<4>().0.iter_mut().zip(row) {
                p.copy_from_slice(&[v, v, v, 255]);
            }
        }
        &rgba
    } else {
        &layer.bitmap
    };
    let mut wire = exr_image_layer {
        bitmap: bitmap(pixels),
        interpolate: layer.interpolate.into(),
        mask_mode: layer.mask_mode,
        has_matte: layer.matte.is_some().into(),
        matte: layer.matte.unwrap_or_default(),
        ..Default::default()
    };
    match layer.mask.as_deref() {
        Some(mask) => with_layer(mask, &mut |inner| {
            wire.mask = std::ptr::from_ref(inner).cast_mut();
            use_layer(&wire)
        }),
        None => use_layer(&wire),
    }
}
fn invoke(f: impl FnOnce(&mut exr_error) -> exr_status) -> Result<()> {
    let mut e = exr_error::default();
    callback(f(&mut e), &e)
}

struct Group {
    /// Blend mode of the enclosing scope.
    blend: PdfBlendMode,
    /// The host saw the begin callback and is owed the matching end.
    opened: bool,
}
pub(crate) struct Commands<'a> {
    sink: exr_draw_sink_ex,
    control: Option<&'a Control<'a>>,
    blend: PdfBlendMode,
    saved: Vec<PdfBlendMode>,
    groups: Vec<Group>,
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
            blend: PdfBlendMode::Normal,
            saved: Vec::new(),
            groups: Vec::new(),
        }
    }
    pub(crate) fn finish(self) -> Result<()> {
        if self.groups.is_empty() && self.saved.is_empty() {
            check_cancelled(self.control)
        } else {
            Err(Error::format("Unbalanced PDF drawing scopes"))
        }
    }
    /// Announce the blend mode of the next primitive. A sink without blend
    /// support can still paint pages that only use Normal.
    fn primitive(&self) -> Result<()> {
        check_cancelled(self.control)?;
        if let Some(f) = self.sink.blend {
            // SAFETY: host-supplied live context and a writable temporary error record.
            invoke(|e| unsafe { f(self.sink.base.context, self.blend as exr_blend_mode, e) })
        } else if self.blend == PdfBlendMode::Normal {
            Ok(())
        } else {
            Err(Error::format("Draw sink lacks blend support"))
        }
    }
    pub(crate) fn wants_image(&self) -> bool {
        self.sink.base.image.is_some()
    }
    pub(crate) fn bitmap(&self, b: Bitmap, m: [f64; 6]) -> Result<()> {
        let layer = exr_image_layer {
            bitmap: bitmap(&b),
            ..Default::default()
        };
        if let Some(f) = self.sink.base.image {
            // SAFETY: the bitmap and matrix outlive the synchronous call.
            invoke(|e| unsafe { f(self.sink.base.context, &layer, m.as_ptr(), 1., e) })?;
        }
        Ok(())
    }
    /// Sample a gradient for a sink that only accepts shading bitmaps. The
    /// bitmap spans the gradient geometry, extensions need procedural paint.
    fn gradient(
        &self,
        source: &mut dyn PdfPaintSource,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        let f = self
            .sink
            .shading
            .ok_or_else(|| Error::unsupported("Draw sink cannot paint shadings"))?;
        let area = if let Some([x0, y0, x1, y1]) = source.bounds() {
            Affine::new([x1 - x0, 0., 0., y1 - y0, x0, y0])
        } else {
            let (w, h) = self
                .extent()?
                .ok_or_else(|| Error::unsupported("Unbounded shading needs a sink extent"))?;
            Affine::new(matrix).inverse() * Affine::scale_non_uniform(w.into(), h.into())
        };
        if !area.is_finite() || area.determinant() == 0. {
            return Ok(());
        }
        let mut b = Bitmap::filled(GRADIENT_SIZE, GRADIENT_SIZE, PixelFormat::Rgba8, 0)?;
        let step = 1. / f64::from(GRADIENT_SIZE);
        for (y, row) in b.pixels.chunks_exact_mut(b.stride as usize).enumerate() {
            check_cancelled(self.control)?;
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let at = area * Point::new((x as f64 + 0.5) * step, (y as f64 + 0.5) * step);
                let s = source.sample(at.x, at.y, GROUP_RGB)?;
                let [r, g, b, _] = s.components;
                *pixel = [r, g, b, s.shape * s.opacity * alpha]
                    .map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
            }
        }
        let m = (Affine::new(matrix) * area).as_coeffs();
        // SAFETY: the raster and matrix are borrowed only for this callback.
        invoke(|e| unsafe { f(self.sink.base.context, &bitmap(&b), m.as_ptr(), e) })
    }
}

/// Paint callback context. It lives on the stack for one host call.
struct Sampler<'p> {
    source: &'p mut dyn PdfPaintSource,
    failure: Option<Error>,
}
unsafe extern "C" fn sample(
    context: *mut c_void,
    x: f64,
    y: f64,
    space: u32,
    components: *mut f64,
    shape: *mut f64,
    opacity: *mut f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host passes back the context of the active paint call and
    // supplies the four components and two scalars as writable outputs.
    unsafe {
        status(error, || {
            if context.is_null() || components.is_null() || shape.is_null() || opacity.is_null() {
                return Err(Error::argument("Invalid paint sample output"));
            }
            let sampler = &mut *context.cast::<Sampler<'_>>();
            if let Some(e) = &sampler.failure {
                return Err(e.clone());
            }
            let s = sampler
                .source
                .sample(x, y, space)
                .inspect_err(|e| sampler.failure = Some(e.clone()))?;
            let count = if space == GROUP_CMYK { 4 } else { 3 };
            for (i, v) in s.components[..count].iter().enumerate() {
                components.add(i).write(*v);
            }
            shape.write(s.shape);
            opacity.write(s.opacity);
            Ok(())
        })
    }
}

impl PdfDevice for Commands<'_> {
    fn extent(&self) -> Result<Option<(u32, u32)>> {
        let Some(f) = self.sink.extent else {
            return Ok(None);
        };
        let (mut w, mut h) = (0, 0);
        // SAFETY: the callback fills exclusive stack-local scalar outputs.
        invoke(|e| unsafe { f(self.sink.base.context, &mut w, &mut h, e) })?;
        Ok(Some((w, h)))
    }
    fn image_space(&self) -> u32 {
        let native = match self.sink.image_space {
            // SAFETY: the query only receives the live sink context.
            Some(f) => unsafe { f(self.sink.base.context) == EXR_GROUP_CMYK },
            None => self.sink.image_cmyk.is_some(),
        };
        if native { GROUP_CMYK } else { GROUP_RGB }
    }
    fn wants_path_inks(&self) -> bool {
        self.sink.path_cmyk.is_some()
            && (self.sink.image_space.is_none() || self.image_space() == GROUP_CMYK)
    }
    fn wants_images(&self) -> bool {
        self.wants_image() || self.sink.image_cmyk.is_some()
    }
    fn path(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
    ) -> Result<()> {
        let base = self.sink.base;
        let native = inks.zip(self.sink.path_cmyk);
        if native.is_none() && base.path.is_none() {
            return Ok(());
        }
        let items = segments(path)?;
        let wire = exr_draw_style {
            fill: style.fill,
            stroke: style.stroke,
            flags: style.flags,
            rule: rule(style.rule),
            line: exr_path_stroke {
                width: style.line.width,
                miter_limit: style.line.miter_limit,
                cap: match style.line.cap {
                    PdfLineCap::Butt => EXR_CAP_BUTT,
                    PdfLineCap::Round => EXR_CAP_ROUND,
                    PdfLineCap::Square => EXR_CAP_SQUARE,
                },
                join: match style.line.join {
                    PdfLineJoin::Miter => EXR_JOIN_MITER,
                    PdfLineJoin::Round => EXR_JOIN_ROUND,
                    PdfLineJoin::Bevel => EXR_JOIN_BEVEL,
                },
            },
            dashes: array_ptr(&style.dashes),
            dash_count: style.dashes.len(),
            dash_phase: style.dash_phase,
            stroke_matrix: style.stroke_matrix.as_ref().map_or(null(), |m| m.as_ptr()),
        };
        self.primitive()?;
        let (p, n, m) = (items.as_ptr(), items.len(), matrix.as_ptr());
        if let Some(((fill, stroke), f)) = native {
            // SAFETY: segments, style, dashes, matrices and inks outlive this call.
            invoke(|e| unsafe {
                f(
                    base.context,
                    p,
                    n,
                    m,
                    &wire,
                    fill.as_ptr(),
                    stroke.as_ptr(),
                    e,
                )
            })
        } else if let Some(f) = base.path {
            // SAFETY: segments, style, dashes and matrices outlive this call.
            invoke(|e| unsafe { f(base.context, p, n, m, &wire, e) })
        } else {
            Ok(())
        }
    }
    fn image(
        &mut self,
        layer: &PdfImageLayer,
        inks: Option<&Bitmap>,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        let base = self.sink.base;
        let native = inks.zip(self.sink.image_cmyk);
        if native.is_none() && base.image.is_none() {
            return Ok(());
        }
        self.primitive()?;
        let m = matrix.as_ptr();
        with_layer(layer, &mut |wire| {
            if let Some((inks, f)) = native {
                // SAFETY: the linked layers, inks and matrix outlive this call.
                invoke(|e| unsafe { f(base.context, wire, &bitmap(inks), m, alpha, e) })
            } else if let Some(f) = base.image {
                // SAFETY: the linked layers and matrix outlive this call.
                invoke(|e| unsafe { f(base.context, wire, m, alpha, e) })
            } else {
                Ok(())
            }
        })
    }
    fn clip(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        fill: PdfFillRule,
        accumulate: bool,
    ) -> Result<()> {
        let base = self.sink.base;
        let Some(f) = base.clip else { return Ok(()) };
        let items = segments(path)?;
        // SAFETY: the segments and matrix are borrowed for this call.
        invoke(|e| unsafe {
            f(
                base.context,
                array_ptr(&items),
                items.len(),
                matrix.as_ptr(),
                rule(fill),
                accumulate.into(),
                e,
            )
        })
    }
    fn state(&mut self, event: PdfDrawState) -> Result<()> {
        let op = match event {
            PdfDrawState::Save => EXR_DRAW_SAVE,
            PdfDrawState::Restore => EXR_DRAW_RESTORE,
            PdfDrawState::BeginClip => EXR_DRAW_BEGIN_CLIP,
            PdfDrawState::EndClip => EXR_DRAW_END_CLIP,
        };
        if event == PdfDrawState::Restore {
            self.blend = self
                .saved
                .pop()
                .ok_or_else(|| Error::format("Unbalanced PDF drawing scopes"))?;
        }
        if let Some(f) = self.sink.base.state {
            // SAFETY: a live sink retains its context through all synchronous commands.
            invoke(|e| unsafe { f(self.sink.base.context, op, e) })?;
        }
        if event == PdfDrawState::Save {
            self.saved.push(self.blend);
        }
        Ok(())
    }
    fn blend(&mut self, mode: PdfBlendMode) -> Result<()> {
        self.blend = mode;
        Ok(())
    }
    fn begin_group(&mut self, opacity: f64, mode: PdfBlendMode, flags: u32) -> Result<()> {
        check_cancelled(self.control)?;
        let context = self.sink.base.context;
        let blend = mode as exr_blend_mode;
        let knockout = flags & GROUP_KNOCKOUT != 0;
        let opened = if let Some(f) = self.sink.begin_group {
            // Gray paint arrives as equal RGB components.
            let flags = if flags & GROUP_GRAY != 0 {
                flags & !GROUP_GRAY | GROUP_RGB
            } else {
                flags
            };
            // SAFETY: group callbacks share the base sink's live context.
            invoke(|e| unsafe { f(context, opacity, blend, flags, e) })?;
            true
        } else if let Some(f) = self.sink.begin_layer {
            if knockout || flags & GROUP_ISOLATED == 0 || flags & GROUP_CMYK != 0 {
                return Err(Error::unsupported(
                    "Draw sink only supports isolated RGB groups",
                ));
            }
            // SAFETY: layer callbacks share the base sink's live context.
            invoke(|e| unsafe { f(context, opacity, blend, e) })?;
            true
        } else if opacity >= 1. && mode == PdfBlendMode::Normal && !knockout {
            false
        } else {
            return Err(Error::format("Draw sink lacks transparency groups"));
        };
        self.groups.push(Group {
            blend: std::mem::take(&mut self.blend),
            opened,
        });
        Ok(())
    }
    fn end_layer(&mut self, commit: bool) -> Result<()> {
        let group = self
            .groups
            .pop()
            .ok_or_else(|| Error::format("Unbalanced PDF drawing scopes"))?;
        self.blend = group.blend;
        if group.opened
            && let Some(f) = self.sink.end_layer
        {
            // SAFETY: every opened group receives one matching close, even on failure.
            invoke(|e| unsafe { f(self.sink.base.context, commit.into(), e) })?;
        }
        Ok(())
    }
    fn soft_mask(&mut self, mask: Option<&[u8]>, width: u32, height: u32) -> Result<()> {
        let context = self.sink.base.context;
        match (self.sink.soft_mask, mask) {
            (Some(f), mask) => {
                let p = mask.map_or(null(), <[u8]>::as_ptr);
                // SAFETY: a mask is contiguous, width * height bytes, and borrowed for the call.
                invoke(|e| unsafe { f(context, p, width as usize, height as usize, e) })
            }
            (None, Some(_)) => Err(Error::unsupported("Draw sink lacks soft masks")),
            (None, None) => Ok(()),
        }
    }
    fn shading(&mut self, b: &Bitmap, matrix: [f64; 6]) -> Result<()> {
        let f = self
            .sink
            .shading
            .ok_or_else(|| Error::unsupported("Draw sink cannot paint shadings"))?;
        self.primitive()?;
        // SAFETY: the raster and matrix are borrowed only for this callback.
        invoke(|e| unsafe { f(self.sink.base.context, &bitmap(b), matrix.as_ptr(), e) })
    }
    fn alpha_source(&mut self, flags: u32) -> Result<()> {
        if let Some(f) = self.sink.alpha_source {
            // SAFETY: the callback receives only the live context and flags.
            invoke(|e| unsafe { f(self.sink.base.context, flags, e) })
        } else if flags & ALPHA_CONSTANT_SHAPE != 0 {
            Err(Error::unsupported("Draw sink cannot treat alpha as shape"))
        } else {
            Ok(())
        }
    }
    fn paint(
        &mut self,
        source: &mut dyn PdfPaintSource,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        self.primitive()?;
        let Some(f) = self.sink.paint else {
            return self.gradient(source, matrix, alpha);
        };
        let mut sampler = Sampler {
            source,
            failure: None,
        };
        let wire = exr_paint_source {
            struct_size: size_of::<exr_paint_source>(),
            sample: Some(sample),
            context: (&raw mut sampler).cast(),
        };
        // SAFETY: the source record and its sampler stay alive for the whole
        // synchronous call and are not touched here until it returns.
        let result =
            invoke(|e| unsafe { f(self.sink.base.context, &wire, matrix.as_ptr(), alpha, e) });
        sampler.failure.map_or(result, Err)
    }
}
