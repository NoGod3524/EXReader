// SPDX-License-Identifier: MIT
//! Font handles own their inputs or retain a shared, immutable host lease.
use crate::{base::bitmap_owned, raw::*, support::*};
use exreader_core::{
    error::{Error, Limits, Result},
    source::FontBytes,
    text::Direction,
};
use exreader_reflow::{graphics::PathSegment, text::*};
use std::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
impl Handle for exr_font {
    type Data = Arc<FontSet>;
}
impl Handle for exr_bidi {
    type Data = (BidiAnalysis, Vec<exr_bidi_scalar>);
}
fn read_direction(direction: exr_direction) -> Result<Direction> {
    match direction {
        EXR_DIRECTION_AUTO => Ok(Direction::Auto),
        EXR_DIRECTION_LTR => Ok(Direction::Ltr),
        EXR_DIRECTION_RTL => Ok(Direction::Rtl),
        _ => Err(Error::argument("Invalid direction")),
    }
}
pub(crate) fn path_view(s: PathSegment) -> exr_path_segment {
    exr_path_segment {
        verb: s.verb as exr_path_verb,
        points: s.points.map(|p| exr_path_point { x: p.x, y: p.y }),
    }
}
unsafe fn font_inputs(inputs: *const exr_font_input, count: usize) -> Result<Vec<FontInput>> {
    let mut remain = MAX_FONT_BYTES;
    // SAFETY: only copy declared readable input ranges after checking budgets.
    unsafe {
        slice(inputs, count, MAX_FONT_FACES)?
            .iter()
            .map(|f| {
                let data = slice(f.data.cast::<u8>(), f.size, remain)?;
                remain -= data.len();
                Ok(FontInput::from_vec(data.to_vec(), f.face_index))
            })
            .collect()
    }
}
fn shape_defaults() -> exr_shape_options {
    exr_shape_options {
        font_size: ShapeOptions::default().font_size,
        ..Default::default()
    }
}
unsafe fn shape_with<T>(
    p: *const exr_shape_options,
    call: impl FnOnce(&ShapeOptions<'_>) -> Result<T>,
) -> Result<T> {
    // SAFETY: feature array and control are only borrowed for synchronous shaping.
    unsafe {
        let x = if p.is_null() {
            shape_defaults()
        } else {
            *input(p)?
        };
        let features = slice(x.features, x.feature_count, 256)?
            .iter()
            .map(|f| ShapeFeature {
                tag: f.tag,
                value: f.value,
            })
            .collect::<Vec<_>>();
        with_control(&x.control, |control| {
            call(&ShapeOptions {
                font_size: x.font_size,
                style_flags: x.style_flags,
                script: x.script,
                language: x.language,
                context_before: x.context_before,
                context_after: x.context_after,
                direction: read_direction(x.direction)?,
                features: &features,
                control,
            })
        })
    }
}

const _: crate::contracts::exr_font_create = exr_font_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_create(
    inputs: *const exr_font_input,
    count: usize,
    out: *mut *mut exr_font,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = give(Arc::new(FontSet::create(&font_inputs(inputs, count)?)?));
            Ok(())
        })
    }
}

// One lease covers every face, including any retained by cloned layouts and
// PDF fallback resolvers. Validation failures leave ownership with the caller.
struct FontLease {
    context: *mut c_void,
    release: unsafe extern "C" fn(*mut c_void),
    committed: AtomicBool,
}

// SAFETY: the context is opaque. The SDK permits release on the thread that
// drops the last reference and the host keeps it valid until then.
unsafe impl Send for FontLease {}
// SAFETY: no shared operation dereferences the context. Only Drop invokes it.
unsafe impl Sync for FontLease {}

impl Drop for FontLease {
    fn drop(&mut self) {
        if *self.committed.get_mut() {
            // SAFETY: the final owner releases the successfully adopted context once.
            unsafe { (self.release)(self.context) };
        }
    }
}

struct BorrowedFace {
    ptr: *const u8,
    len: usize,
    _lease: Arc<FontLease>,
}

// SAFETY: the host guarantees the allocation is readable and immutable on
// every thread until the shared lease is released.
unsafe impl Send for BorrowedFace {}
// SAFETY: all reads are shared and the lease outlives every slice.
unsafe impl Sync for BorrowedFace {}

impl AsRef<[u8]> for BorrowedFace {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: verified nonempty and bounded at creation. The host supplies
        // a single live immutable allocation for the lifetime of the lease.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

const _: crate::contracts::exr_font_create_borrowed = exr_font_create_borrowed;
/// # Safety
/// Descriptors and output slots must be valid for this call. The font ranges
/// must remain immutable and readable until the single release callback, which
/// may run on the thread dropping the last dependent handle. On failure the
/// host keeps ownership and no callback is made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_create_borrowed(
    inputs: *const exr_font_input,
    count: usize,
    context: *mut c_void,
    release: exr_context_release_fn,
    out: *mut *mut exr_font,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: caller provides readable descriptors and exclusive output slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let release =
                release.ok_or_else(|| Error::argument("Missing font release callback"))?;
            if inputs.is_null() || count == 0 {
                return Err(Error::argument("Missing font inputs"));
            }
            let inputs = slice(inputs, count, MAX_FONT_FACES)?;
            let lease = Arc::new(FontLease {
                context,
                release,
                committed: AtomicBool::new(false),
            });
            let mut remaining = MAX_FONT_BYTES;
            let mut faces = Vec::with_capacity(count);
            for input in inputs {
                if input.data.is_null() || input.size == 0 || input.face_index > i32::MAX as u32 {
                    return Err(Error::argument("Invalid font input"));
                }
                remaining = remaining
                    .checked_sub(input.size)
                    .ok_or_else(|| Error::limit("Font set exceeds byte budget"))?;
                let face = BorrowedFace {
                    ptr: input.data.cast(),
                    len: input.size,
                    _lease: lease.clone(),
                };
                faces.push((FontBytes::new(Arc::new(face)), input.face_index));
            }
            *out = give(Arc::new(FontSet::create_shared(&faces)?));
            lease.committed.store(true, Ordering::Release);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_create_glyphs = exr_font_create_glyphs;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_create_glyphs(
    inputs: *const exr_font_input,
    count: usize,
    out: *mut *mut exr_font,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = give(Arc::new(FontSet::create_glyphs(&font_inputs(
                inputs, count,
            )?)?));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_create_variable = exr_font_create_variable;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_create_variable(
    inputs: *const exr_font_input,
    count: usize,
    coordinates: *const exr_font_coordinate,
    coordinate_count: usize,
    out: *mut *mut exr_font,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let coords = slice(coordinates, coordinate_count, MAX_FONT_COORDS)?
                .iter()
                .map(|x| FontCoordinate {
                    font_index: x.font_index,
                    tag: x.tag,
                    value: x.value,
                })
                .collect::<Vec<_>>();
            *out = give(Arc::new(FontSet::create_variable(
                &font_inputs(inputs, count)?,
                &coords,
            )?));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_open = exr_font_open;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_open(
    path: *const c_char,
    out: *mut *mut exr_font,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = give(Arc::new(FontSet::open(string(path)?)?));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_free = exr_font_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_free(font: *mut exr_font) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(font));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_count = exr_font_count;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_count(font: *const exr_font) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(font)?.count())) }
}

const _: crate::contracts::exr_font_has_glyph = exr_font_has_glyph;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_has_glyph(
    font: *const exr_font,
    font_index: usize,
    codepoint: u32,
) -> c_int {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(font)?.has_glyph(font_index, codepoint).into())) }
}

const _: crate::contracts::exr_font_source = exr_font_source;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_source(
    font: *const exr_font,
    index: usize,
    source: *mut exr_font_input,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(source)?;
            let (data, face_index) = get(font)?.encoded_source(index)?;
            *out = exr_font_input {
                data: data.as_ptr().cast(),
                size: data.len(),
                face_index,
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_axes = exr_font_axes;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_axes(
    font: *const exr_font,
    font_index: usize,
    out: *mut *mut exr_font_axis,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let axes = get(font)?.axes(font_index)?;
            *p = owned_slice(
                axes.iter()
                    .map(|x| exr_font_axis {
                        tag: x.tag,
                        flags: x.flags,
                        minimum: x.minimum,
                        initial: x.initial,
                        maximum: x.maximum,
                        value: x.value,
                    })
                    .collect(),
            );
            *n = axes.len();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_cache_stats_get = exr_font_cache_stats_get;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_cache_stats_get(
    font: *const exr_font,
    out: *mut exr_font_cache_stats,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = sized_output(out)?;
            out.struct_size = size_of::<exr_font_cache_stats>();
            let x = get(font)?.cache_stats();
            *out = exr_font_cache_stats {
                struct_size: size_of::<exr_font_cache_stats>(),
                glyph_requests: x.glyph_requests,
                glyph_hits: x.glyph_hits,
                glyph_misses: x.glyph_misses,
                shaping_requests: x.shaping_requests,
                shaping_hits: x.shaping_hits,
                shaping_misses: x.shaping_misses,
                glyph_evictions: x.glyph_evictions,
                shaping_evictions: x.shaping_evictions,
                shaping_bypasses: x.shaping_bypasses,
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_color_info_get = exr_font_color_info_get;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_color_info_get(
    font: *mut exr_font,
    font_index: usize,
    glyph: u32,
    out: *mut exr_font_color_info,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            if out.is_null() || !out.is_aligned() {
                return Err(Error::argument("Invalid output pointer"));
            }
            let declared = *input(out.cast::<usize>())?;
            let min_size = size_of::<exr_font_color_info>();
            if declared < min_size || declared > 4096 {
                return Err(Error::argument("Unexpected output struct_size"));
            }
            if declared > min_size
                && slice(out.cast::<u8>().add(min_size), declared - min_size, 4096)?
                    .iter()
                    .any(|&b| b != 0)
            {
                return Err(Error::argument("Unsupported nonzero structure extension"));
            }
            out.write(exr_font_color_info {
                struct_size: min_size,
                ..Default::default()
            });
            let out_ref = &mut *out;
            let x = controlled(control, |c| {
                get(font)?.color_info_with_control(font_index, glyph, c)
            })?;
            *out_ref = exr_font_color_info {
                struct_size: min_size,
                kind: x.kind as u32,
                variable: x.variable.into(),
                has_clip_box: x.clip_box.is_some().into(),
                clip_box: x.clip_box.unwrap_or_default(),
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_color_layers = exr_font_color_layers;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_color_layers(
    font: *mut exr_font,
    font_index: usize,
    glyph: u32,
    palette: usize,
    foreground: u32,
    out: *mut *mut exr_font_color_layer,
    count: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let layers = controlled(control, |c| {
                get(font)?.color_layers_with_control(font_index, glyph, palette, foreground, c)
            })?;
            *n = layers.len();
            *p = owned_slice(
                layers
                    .into_iter()
                    .map(|x| exr_font_color_layer {
                        glyph: x.glyph,
                        color: x.color,
                    })
                    .collect(),
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_color_palettes = exr_font_color_palettes;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_color_palettes(
    font: *const exr_font,
    font_index: usize,
    palettes: *mut usize,
    entries: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(palettes)?;
            let n = output(entries)?;
            (*p, *n) = get(font)?.color_palettes(font_index)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_glyph_image = exr_font_glyph_image;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_glyph_image(
    font: *mut exr_font,
    font_index: usize,
    glyph: u32,
    pixels: f32,
    out: *mut exr_glyph_image,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            if let Some(x) = controlled(control, |c| {
                get(font)?.glyph_image_with_control(font_index, glyph, pixels, c)
            })? {
                *out = exr_glyph_image {
                    bitmap: bitmap_owned(x.bitmap),
                    left: x.left,
                    top: x.top,
                    scale: x.scale,
                    flags: x.flags,
                };
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_glyph_outline = exr_font_glyph_outline;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_glyph_outline(
    font: *mut exr_font,
    font_index: usize,
    glyph: u32,
    out: *mut *mut exr_path_segment,
    count: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let path = controlled(control, |c| {
                get(font)?.glyph_outline_with_control(font_index, glyph, c)
            })?;
            *n = path.len();
            *p = owned_slice(path.into_iter().map(path_view).collect());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_glyph_matrix = exr_glyph_matrix;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_glyph_matrix(
    glyph: *const exr_glyph,
    matrix: *mut f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(matrix.cast::<[f64; 6]>())?;
            let x = input(glyph)?;
            *out = glyph_matrix(&Glyph {
                start: x.start,
                end: x.end,
                codepoint: x.codepoint,
                glyph: x.glyph,
                x: x.x,
                baseline: x.baseline,
                advance: x.advance,
                size: x.size,
                page: x.page,
                node: x.node,
                color: x.color,
                flags: x.flags,
                clip_left: x.clip_left,
                clip_right: x.clip_right,
                line_height: x.line_height,
                cluster_start: x.cluster_start,
                cluster_end: x.cluster_end,
                boundaries: x.boundaries,
                font_index: x.font_index,
                offset_x: x.offset_x,
                offset_y: x.offset_y,
                bidi_level: x.bidi_level,
            })?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_text_analyze = exr_text_analyze;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_analyze(
    text: *const c_char,
    size: usize,
    boundaries: *mut *mut c_uchar,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(boundaries)?;
            if text.is_null() {
                return Err(Error::argument("Text pointer is null"));
            }
            *out = owned_slice(text_analyze(crate::support::text(
                text,
                size,
                Limits::MAX_TEXT,
            )?)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_bidi_analyze = exr_bidi_analyze;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bidi_analyze(
    text: *const c_char,
    size: usize,
    direction: exr_direction,
    out: *mut *mut exr_bidi,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            if text.is_null() {
                return Err(Error::argument("Text pointer is null"));
            }
            let b = BidiAnalysis::analyze(
                crate::support::text(text, size, Limits::MAX_TEXT)?,
                read_direction(direction)?,
            )?;
            let s = b
                .scalars()
                .iter()
                .map(|x| exr_bidi_scalar {
                    start: x.start,
                    end: x.end,
                    codepoint: x.codepoint,
                    level: x.level,
                })
                .collect();
            *out = give((b, s));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_bidi_free = exr_bidi_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bidi_free(bidi: *mut exr_bidi) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(bidi));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_bidi_base_level = exr_bidi_base_level;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bidi_base_level(bidi: *const exr_bidi, scalar_index: usize) -> c_uint {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(bidi)?.0.base_level(scalar_index))) }
}

const _: crate::contracts::exr_bidi_mirror = exr_bidi_mirror;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bidi_mirror(codepoint: u32) -> u32 {
    value(codepoint, || Ok(bidi_mirror(codepoint)))
}

const _: crate::contracts::exr_bidi_reorder = exr_bidi_reorder;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bidi_reorder(
    bidi: *const exr_bidi,
    first: usize,
    count: usize,
    out_order: *mut *mut usize,
    out_count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out_order, out_count)?;
            let order = get(bidi)?.0.reorder(first, count)?;
            *n = order.len();
            *p = owned_slice(order);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_bidi_scalars = exr_bidi_scalars;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bidi_scalars(
    bidi: *const exr_bidi,
    count: *mut usize,
) -> *const exr_bidi_scalar {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(std::ptr::null(), || {
            set(count, 0);
            let items = &get(bidi)?.1;
            set(count, items.len());
            Ok(array_ptr(items))
        })
    }
}

const _: crate::contracts::exr_shape_defaults = exr_shape_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_shape_defaults() -> exr_shape_options {
    value(exr_shape_options::default(), || Ok(shape_defaults()))
}

const _: crate::contracts::exr_shape = exr_shape;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_shape(
    font: *mut exr_font,
    font_index: usize,
    utf8: *const c_char,
    size: usize,
    options: *const exr_shape_options,
    out: *mut *mut exr_shaped_glyph,
    out_count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_count)?;
            let f = get(font)?;
            let text = text(utf8, size, Limits::MAX_TEXT)?;
            let run = shape_with(options, |o| f.shape_sdk(font_index, text, o, false))?;
            *n = run.len();
            *p = owned_slice(
                run.into_iter()
                    .map(|x| exr_shaped_glyph {
                        start: x.start,
                        end: x.end,
                        glyph: x.glyph,
                        advance_x: x.advance_x,
                        advance_y: x.advance_y,
                        offset_x: x.offset_x,
                        offset_y: x.offset_y,
                        flags: x.flags,
                    })
                    .collect(),
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_shape_vertical = exr_shape_vertical;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_shape_vertical(
    font: *mut exr_font,
    font_index: usize,
    utf8: *const c_char,
    size: usize,
    options: *const exr_shape_options,
    out: *mut *mut exr_shaped_glyph,
    out_count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_count)?;
            let f = get(font)?;
            let text = text(utf8, size, Limits::MAX_TEXT)?;
            let run = shape_with(options, |o| f.shape_sdk(font_index, text, o, true))?;
            *n = run.len();
            *p = owned_slice(
                run.into_iter()
                    .map(|x| exr_shaped_glyph {
                        start: x.start,
                        end: x.end,
                        glyph: x.glyph,
                        advance_x: x.advance_x,
                        advance_y: x.advance_y,
                        offset_x: x.offset_x,
                        offset_y: x.offset_y,
                        flags: x.flags,
                    })
                    .collect(),
            );
            Ok(())
        })
    }
}

use exreader_reflow::font_manager::*;
pub(crate) struct Managed {
    manager: FontManager,
    faces: Vec<exr_font_face_info>,
    skips: Vec<exr_font_skip>,
    _arena: Arena,
}
impl Handle for exr_font_manager {
    type Data = Managed;
}
fn managed(manager: FontManager) -> Result<*mut exr_font_manager> {
    let mut a = Arena::default();
    let mut faces = Vec::new();
    for i in 0..manager.face_count() {
        let x = manager.face(i)?;
        faces.push(exr_font_face_info {
            struct_size: size_of::<exr_font_face_info>(),
            family: a.string(&x.family),
            style_name: a.string(&x.style_name),
            path: a.string(&x.path),
            weight: x.weight.into(),
            face_index: x.face_index,
            style: x.style,
            scripts: x.scripts,
            location: x.location,
            codepoints: x.codepoints,
        });
    }
    let skips = (0..manager.summary().skipped)
        .filter_map(|i| manager.skip(i))
        .map(|x| exr_font_skip {
            path: a.string(&x.path),
            reason: x.reason as u32,
            detail: a.string(&x.detail),
        })
        .collect();
    Ok(give(Managed {
        manager,
        faces,
        skips,
        _arena: a,
    }))
}
unsafe fn manager_options(p: *const exr_font_manager_options) -> Result<FontManagerOptions> {
    // SAFETY: versioned input and the arrays and strings it references are
    // borrowed until this constructor returns. The Rust options own copies.
    unsafe {
        let x = versioned(p, &[size_of::<exr_font_manager_options>()])?;
        let locations = slice(x.locations, x.location_count, 65536)?
            .iter()
            .map(|l| {
                Ok(FontLocation {
                    kind: match l.kind as i32 {
                        EXR_FONT_LOCATION_DIRECTORY => FontLocationKind::Directory,
                        EXR_FONT_LOCATION_FILE => FontLocationKind::File,
                        _ => return Err(Error::argument("Invalid font location")),
                    },
                    flags: l.flags,
                    path: string(l.path)?.into(),
                })
            })
            .collect::<Result<_>>()?;
        let fallback_families = slice(x.fallback_families, x.fallback_count, 65536)?
            .iter()
            .map(|f| string(*f).map(str::to_owned))
            .collect::<Result<_>>()?;
        Ok(FontManagerOptions {
            locations,
            fallback_families,
            serif_families: optional(x.serif_families)?.map(str::to_owned),
            sans_serif_families: optional(x.sans_serif_families)?.map(str::to_owned),
            cache_path: optional(x.cache_path)?.map(Into::into),
            flags: x.flags,
        })
    }
}
fn style_input(style: u32) -> Result<u32> {
    if style > FONT_STYLE_BOLD_ITALIC {
        Err(Error::argument("Invalid font style"))
    } else {
        Ok(style)
    }
}

const _: crate::contracts::exr_font_manager_open = exr_font_manager_open;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_open(
    config_path: *const c_char,
    out: *mut *mut exr_font_manager,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = managed(FontManager::open(string(config_path)?)?)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_manager_create = exr_font_manager_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_create(
    options: *const exr_font_manager_options,
    out: *mut *mut exr_font_manager,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = managed(FontManager::create(&manager_options(options)?)?)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_manager_free = exr_font_manager_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_free(manager: *mut exr_font_manager) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(manager));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_manager_face_count = exr_font_manager_face_count;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_face_count(manager: *const exr_font_manager) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(manager)?.faces.len())) }
}

const _: crate::contracts::exr_font_manager_face = exr_font_manager_face;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_face(
    manager: *const exr_font_manager,
    index: usize,
    out: *mut exr_font_face_info,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = sized_output(out)?;
            *p = *get(manager)?
                .faces
                .get(index)
                .ok_or_else(|| Error::argument("Invalid face index"))?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_manager_face_covers = exr_font_manager_face_covers;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_face_covers(
    manager: *const exr_font_manager,
    index: usize,
    codepoint: u32,
) -> c_int {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(0, || {
            Ok(get(manager)?.manager.face_covers(index, codepoint).into())
        })
    }
}

const _: crate::contracts::exr_font_manager_has_family = exr_font_manager_has_family;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_has_family(
    manager: *const exr_font_manager,
    family: *const c_char,
) -> c_int {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(0, || {
            Ok(get(manager)?.manager.has_family(string(family)?).into())
        })
    }
}

const _: crate::contracts::exr_font_manager_pick = exr_font_manager_pick;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_pick(
    manager: *const exr_font_manager,
    family: *const c_char,
    style: c_uint,
    codepoint: u32,
    out: *mut exr_font_pick_result,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = sized_output(out)?;
            let x = get(manager)?.manager.pick(
                optional(family)?.unwrap_or_default(),
                style_input(style)?,
                codepoint,
            )?;
            *p = exr_font_pick_result {
                struct_size: size_of::<exr_font_pick_result>(),
                face: x.face.unwrap_or(usize::MAX),
                chain_position: x.chain_position.unwrap_or(usize::MAX),
                step: x.step as u32,
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_manager_summary_get = exr_font_manager_summary_get;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_summary_get(
    manager: *const exr_font_manager,
    out: *mut exr_font_manager_summary,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = sized_output(out)?;
            let x = get(manager)?.manager.summary();
            *p = exr_font_manager_summary {
                struct_size: size_of::<exr_font_manager_summary>(),
                cache: x.cache as u32,
                cache_written: x.cache_written.into(),
                cache_write_status: x.cache_write_status as exr_status,
                families: x.families,
                files: x.files,
                faces: x.faces,
                skipped: x.skipped,
                parsed_files: x.parsed_files,
                cached_files: x.cached_files,
                elapsed_ms: x.elapsed_ms,
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_manager_skip = exr_font_manager_skip;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_skip(
    manager: *const exr_font_manager,
    index: usize,
    out: *mut exr_font_skip,
) -> c_int {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(0, || {
            let p = output(out)?;
            let Some(x) = get(manager)?.skips.get(index) else {
                return Ok(0);
            };
            *p = *x;
            Ok(1)
        })
    }
}

const _: crate::contracts::exr_font_manager_chain = exr_font_manager_chain;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_chain(
    manager: *const exr_font_manager,
    family: *const c_char,
    style: c_uint,
    out: *mut *mut exr_font_chain_link,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = get(manager)?
                .manager
                .chain(optional(family)?.unwrap_or_default(), style_input(style)?);
            *n = items.len();
            *p = owned_slice(
                items
                    .into_iter()
                    .map(|x| exr_font_chain_link {
                        face: x.face,
                        step: x.step as u32,
                    })
                    .collect(),
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_font_manager_create_font = exr_font_manager_create_font;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_font_manager_create_font(
    manager: *const exr_font_manager,
    family: *const c_char,
    style: c_uint,
    out: *mut *mut exr_font,
    faces: *mut *mut usize,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(faces, std::ptr::null_mut());
            set(count, 0);
            let p = output(out)?;
            let (font, map) = get(manager)?
                .manager
                .create_font(optional(family)?.unwrap_or_default(), style_input(style)?)?;
            set(count, map.len());
            if !faces.is_null() {
                set(faces, owned_slice(map));
            }
            *p = give(Arc::new(font));
            Ok(())
        })
    }
}
