// SPDX-License-Identifier: MIT
//! Synchronous C draw-provider to Rust canvas adapter.
use crate::{base::read_bitmap, raw::*, support::*};
use exreader_core::error::{Error, Limits, Result};
use exreader_reflow::graphics::*;
use std::{cell::RefCell, ffi::c_void, mem::offset_of};

pub(crate) unsafe fn matrix_input(p: *const f64) -> Result<[f64; 6]> {
    if p.is_null() {
        return Ok([1., 0., 0., 1., 0., 0.]);
    }
    // SAFETY: all matrix arguments designate six doubles.
    let m = unsafe { *input(p.cast::<[f64; 6]>())? };
    if m.iter()
        .any(|v| !v.is_finite() || v.abs() > Limits::MAX_COORD)
    {
        return Err(Error::argument("Invalid draw matrix"));
    }
    Ok(m)
}

pub(crate) unsafe fn sink_input(p: *const exr_draw_sink_ex) -> Result<exr_draw_sink_ex> {
    // SAFETY: wire version boundaries are the start of each appended field.
    let mut s = unsafe {
        versioned(
            p,
            &[
                offset_of!(exr_draw_sink_ex, begin_layer),
                offset_of!(exr_draw_sink_ex, end_layer),
                offset_of!(exr_draw_sink_ex, begin_group),
                offset_of!(exr_draw_sink_ex, soft_mask),
                offset_of!(exr_draw_sink_ex, extent),
                offset_of!(exr_draw_sink_ex, shading),
                offset_of!(exr_draw_sink_ex, path_cmyk),
                offset_of!(exr_draw_sink_ex, image_cmyk),
                offset_of!(exr_draw_sink_ex, image_space),
                offset_of!(exr_draw_sink_ex, alpha_source),
                offset_of!(exr_draw_sink_ex, paint),
                size_of::<exr_draw_sink_ex>(),
            ],
        )?
    };
    if (s.begin_layer.is_some() || s.begin_group.is_some()) != s.end_layer.is_some() {
        return Err(Error::argument("Unpaired layer callbacks"));
    }
    s.struct_size = size_of::<exr_draw_sink_ex>();
    Ok(s)
}

pub(crate) fn blend_mode(n: exr_blend_mode) -> Result<BlendMode> {
    Ok(match n {
        EXR_BLEND_NORMAL => BlendMode::Normal,
        EXR_BLEND_MULTIPLY => BlendMode::Multiply,
        EXR_BLEND_SCREEN => BlendMode::Screen,
        EXR_BLEND_OVERLAY => BlendMode::Overlay,
        EXR_BLEND_DARKEN => BlendMode::Darken,
        EXR_BLEND_LIGHTEN => BlendMode::Lighten,
        EXR_BLEND_COLOR_DODGE => BlendMode::ColorDodge,
        EXR_BLEND_COLOR_BURN => BlendMode::ColorBurn,
        EXR_BLEND_HARD_LIGHT => BlendMode::HardLight,
        EXR_BLEND_SOFT_LIGHT => BlendMode::SoftLight,
        EXR_BLEND_DIFFERENCE => BlendMode::Difference,
        EXR_BLEND_EXCLUSION => BlendMode::Exclusion,
        EXR_BLEND_HUE => BlendMode::Hue,
        EXR_BLEND_SATURATION => BlendMode::Saturation,
        EXR_BLEND_COLOR => BlendMode::Color,
        EXR_BLEND_LUMINOSITY => BlendMode::Luminosity,
        _ => return Err(Error::argument("Invalid blend mode")),
    })
}
pub(crate) fn fill_rule(v: exr_fill_rule) -> Result<FillRule> {
    match v {
        EXR_FILL_NONZERO => Ok(FillRule::NonZero),
        EXR_FILL_EVENODD => Ok(FillRule::EvenOdd),
        _ => Err(Error::argument("Invalid fill rule")),
    }
}
pub(crate) fn line_input(l: exr_path_stroke) -> Result<PathStroke> {
    Ok(PathStroke {
        width: l.width,
        miter_limit: l.miter_limit,
        cap: match l.cap {
            EXR_CAP_BUTT => LineCap::Butt,
            EXR_CAP_ROUND => LineCap::Round,
            EXR_CAP_SQUARE => LineCap::Square,
            _ => return Err(Error::argument("Invalid line cap")),
        },
        join: match l.join {
            EXR_JOIN_MITER => LineJoin::Miter,
            EXR_JOIN_ROUND => LineJoin::Round,
            EXR_JOIN_BEVEL => LineJoin::Bevel,
            _ => return Err(Error::argument("Invalid line join")),
        },
    })
}
pub(crate) unsafe fn style_input(p: *const exr_draw_style) -> Result<DrawStyle> {
    // SAFETY: all borrowed style data lives through the synchronous call.
    unsafe {
        let s = input(p)?;
        Ok(DrawStyle {
            fill: s.fill,
            stroke: s.stroke,
            flags: s.flags,
            rule: fill_rule(s.rule)?,
            line: line_input(s.line)?,
            dashes: slice(s.dashes, s.dash_count, 4096)?.to_vec(),
            dash_phase: s.dash_phase,
            stroke_matrix: if s.stroke_matrix.is_null() {
                None
            } else {
                Some(matrix_input(s.stroke_matrix)?)
            },
        })
    }
}
pub(crate) unsafe fn path_input(p: *const exr_path_segment, n: usize) -> Result<Vec<PathSegment>> {
    // SAFETY: the caller supplies n readable path segments.
    unsafe { slice(p, n, Limits::MAX_ITEMS)? }
        .iter()
        .map(|v| {
            Ok(PathSegment {
                verb: match v.verb {
                    EXR_PATH_MOVE => PathVerb::Move,
                    EXR_PATH_LINE => PathVerb::Line,
                    EXR_PATH_QUAD => PathVerb::Quad,
                    EXR_PATH_CUBIC => PathVerb::Cubic,
                    EXR_PATH_CLOSE => PathVerb::Close,
                    _ => return Err(Error::argument("Invalid path verb")),
                },
                points: v.points.map(|p| PathPoint { x: p.x, y: p.y }),
            })
        })
        .collect()
}
pub(crate) unsafe fn image_input(p: *const exr_image_layer) -> Result<ImageLayer> {
    let mut ptr = p;
    let mut stack = Vec::new();
    let mut bytes = 0usize;
    while !ptr.is_null() {
        if stack.len() >= 32 || stack.contains(&ptr) {
            return Err(Error::limit("Image mask nesting exceeds limit"));
        }
        // SAFETY: mask nodes are live for the draw call.
        let l = unsafe { input(ptr)? };
        stack.push(ptr);
        bytes = bytes
            .saturating_add((l.bitmap.stride as usize).saturating_mul(l.bitmap.height as usize));
        if bytes > Limits::MAX_INPUT as usize {
            return Err(Error::limit("Image layers exceed input budget"));
        }
        ptr = l.mask;
    }
    let mut image = None;
    for p in stack.into_iter().rev() {
        // SAFETY: each node and pixel buffer remains borrowed until the call returns.
        let (l, b) = unsafe {
            let l = input(p)?;
            (l, read_bitmap(&l.bitmap)?)
        };
        image = Some(ImageLayer {
            bitmap: b,
            mask: image.map(Box::new),
            interpolate: l.interpolate != 0,
            mask_mode: l.mask_mode,
            matte: (l.has_matte != 0).then_some(l.matte),
        });
    }
    image.ok_or_else(|| Error::argument("Missing image layer"))
}

const _: crate::contracts::exr_draw_style_defaults = exr_draw_style_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_draw_style_defaults() -> exr_draw_style {
    value(exr_draw_style::default(), || {
        let s = DrawStyle::default();
        Ok(exr_draw_style {
            fill: s.fill,
            stroke: s.stroke,
            flags: s.flags,
            rule: EXR_FILL_NONZERO,
            line: exr_path_stroke {
                width: s.line.width,
                miter_limit: s.line.miter_limit,
                cap: EXR_CAP_BUTT,
                join: EXR_JOIN_MITER,
            },
            ..Default::default()
        })
    })
}

struct Bridge<'a> {
    target: RefCell<&'a mut dyn DrawSinkEx>,
    failure: RefCell<Option<Error>>,
}

/// Callback context is stack-borrowed and cannot outlive the provider call.
/// Preserve the first failure even if a provider neglects to propagate it.
pub(crate) fn with_sink(
    target: &mut dyn DrawSinkEx,
    draw: impl FnOnce(&exr_draw_sink_ex) -> Result<()>,
) -> Result<()> {
    let bridge = Bridge {
        target: RefCell::new(target),
        failure: RefCell::new(None),
    };
    let context = (&raw const bridge).cast_mut().cast();
    let sink = exr_draw_sink_ex {
        struct_size: size_of::<exr_draw_sink_ex>(),
        base: exr_draw_sink {
            path: Some(path),
            image: Some(image),
            clip: Some(clip),
            state: Some(state),
            context,
        },
        blend: Some(blend),
        begin_layer: Some(layer_begin),
        end_layer: Some(layer_end),
        begin_group: Some(group_begin),
        soft_mask: Some(soft_mask),
        extent: Some(extent),
        shading: Some(shading),
        path_cmyk: Some(path_cmyk),
        image_cmyk: Some(image_cmyk),
        image_space: Some(image_space),
        alpha_source: Some(alpha_source),
        paint: Some(paint),
    };
    let result = draw(&sink);
    bridge.failure.into_inner().map_or(result, Err)
}
unsafe fn invoke(
    p: *mut c_void,
    error: *mut exr_error,
    call: impl FnOnce(&mut dyn DrawSinkEx) -> Result<()>,
) -> exr_status {
    // SAFETY: only with_sink constructs this callback table and context.
    unsafe {
        status(error, || {
            let b = input(p.cast::<Bridge<'_>>())?;
            if let Some(e) = b.failure.borrow().as_ref() {
                return Err(e.clone());
            }
            let mut target = b
                .target
                .try_borrow_mut()
                .map_err(|_| Error::argument("Reentrant draw sink"))?;
            call(*target).inspect_err(|e| *b.failure.borrow_mut() = Some(e.clone()))
        })
    }
}
unsafe extern "C" fn image_space(context: *mut c_void) -> u32 {
    // SAFETY: this context is borrowed by the synchronous provider.
    unsafe {
        value(0, || {
            let b = input(context.cast::<Bridge<'_>>())?;
            let t = b
                .target
                .try_borrow()
                .map_err(|_| Error::argument("Reentrant image space query"))?;
            Ok(t.image_space())
        })
    }
}
unsafe extern "C" fn path(
    context: *mut c_void,
    segments: *const exr_path_segment,
    count: usize,
    matrix: *const f64,
    style: *const exr_draw_style,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.path(
                &path_input(segments, count)?,
                matrix_input(matrix)?,
                &style_input(style)?,
            )
        })
    }
}
unsafe extern "C" fn image(
    context: *mut c_void,
    image: *const exr_image_layer,
    matrix: *const f64,
    alpha: f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.image(&image_input(image)?, matrix_input(matrix)?, alpha)
        })
    }
}
unsafe extern "C" fn clip(
    context: *mut c_void,
    segments: *const exr_path_segment,
    count: usize,
    matrix: *const f64,
    rule: exr_fill_rule,
    accumulate: u32,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.clip(
                &path_input(segments, count)?,
                matrix_input(matrix)?,
                fill_rule(rule)?,
                accumulate != 0,
            )
        })
    }
}
unsafe extern "C" fn state(
    context: *mut c_void,
    state: exr_draw_state,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.state(match state {
                EXR_DRAW_SAVE => DrawState::Save,
                EXR_DRAW_RESTORE => DrawState::Restore,
                EXR_DRAW_BEGIN_CLIP => DrawState::BeginClip,
                EXR_DRAW_END_CLIP => DrawState::EndClip,
                _ => return Err(Error::argument("Invalid draw state")),
            })
        })
    }
}
unsafe extern "C" fn blend(
    context: *mut c_void,
    mode: exr_blend_mode,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe { invoke(context, error, |target| target.blend(blend_mode(mode)?)) }
}
unsafe extern "C" fn layer_begin(
    context: *mut c_void,
    opacity: f64,
    mode: exr_blend_mode,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.begin_layer(opacity, blend_mode(mode)?)
        })
    }
}
unsafe extern "C" fn layer_end(
    context: *mut c_void,
    commit: u32,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe { invoke(context, error, |target| target.end_layer(commit != 0)) }
}
unsafe extern "C" fn group_begin(
    context: *mut c_void,
    opacity: f64,
    mode: exr_blend_mode,
    flags: u32,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.begin_group(opacity, blend_mode(mode)?, flags)
        })
    }
}
unsafe extern "C" fn soft_mask(
    context: *mut c_void,
    mask: *const u8,
    width: usize,
    height: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            if mask.is_null() {
                return target.soft_mask(None, 0, 0);
            }
            let (w, h) = target.extent();
            if width != w as usize || height != h as usize {
                return Err(Error::argument("Invalid mask extent"));
            }
            target.soft_mask(
                Some(slice(
                    mask,
                    width.saturating_mul(height),
                    Limits::MAX_BITMAP_BYTES,
                )?),
                w,
                h,
            )
        })
    }
}
unsafe extern "C" fn extent(
    context: *mut c_void,
    width: *mut u32,
    height: *mut u32,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            let w = output(width)?;
            let h = output(height)?;
            (*w, *h) = target.extent();
            Ok(())
        })
    }
}
unsafe extern "C" fn shading(
    context: *mut c_void,
    bitmap: *const exr_bitmap,
    matrix: *const f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.shading(&read_bitmap(bitmap)?, matrix_input(matrix)?)
        })
    }
}
unsafe extern "C" fn path_cmyk(
    context: *mut c_void,
    segments: *const exr_path_segment,
    count: usize,
    matrix: *const f64,
    style: *const exr_draw_style,
    fill: *const f64,
    stroke: *const f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.path_cmyk(
                &path_input(segments, count)?,
                matrix_input(matrix)?,
                &style_input(style)?,
                *input(fill.cast::<[f64; 4]>())?,
                *input(stroke.cast::<[f64; 4]>())?,
            )
        })
    }
}
unsafe extern "C" fn image_cmyk(
    context: *mut c_void,
    image: *const exr_image_layer,
    inks: *const exr_bitmap,
    matrix: *const f64,
    alpha: f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            target.image_cmyk(
                &image_input(image)?,
                &read_bitmap(inks)?,
                matrix_input(matrix)?,
                alpha,
            )
        })
    }
}
unsafe extern "C" fn alpha_source(
    context: *mut c_void,
    flags: u32,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe { invoke(context, error, |target| target.alpha_source(flags)) }
}
unsafe extern "C" fn paint(
    context: *mut c_void,
    source: *const exr_paint_source,
    matrix: *const f64,
    alpha: f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the synchronous provider supplies the context and borrowed draw arguments.
    unsafe {
        invoke(context, error, |target| {
            let p = versioned(source, &[size_of::<exr_paint_source>()])?;
            let sample = p
                .sample
                .ok_or_else(|| Error::argument("Missing paint sampler"))?;
            let mut paint = |x, y, space| {
                let mut s = PaintSample {
                    components: [0.; 4],
                    shape: 0.,
                    opacity: 0.,
                };
                let mut e = exr_error::default();
                let code = sample(
                    p.context,
                    x,
                    y,
                    space,
                    s.components.as_mut_ptr(),
                    &mut s.shape,
                    &mut s.opacity,
                    &mut e,
                );
                callback(code, &e)?;
                Ok(s)
            };
            target.paint(&mut paint, matrix_input(matrix)?, alpha)
        })
    }
}
