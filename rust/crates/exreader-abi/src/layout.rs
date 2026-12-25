// SPDX-License-Identifier: MIT
//! Stable projections of immutable layouts. An engine cache and its C view
//! share the same payload. C arrays are materialized only on first access.
use crate::{raw::*, support::*};
use exreader_core::{
    error::{Error, Limits, Result},
    text::Direction,
};
use exreader_reflow::{
    layout::*,
    text::{FontSet, Glyph},
};
use std::{
    cell::OnceCell,
    ffi::c_char,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicPtr, Ordering},
    },
};

macro_rules! records {
    ($host:ident, $native:ident, $($field:ident),+) => {
        impl From<$host> for $native {
            fn from(v:$host)->Self { Self { $($field:v.$field),+ } }
        }
        impl From<$native> for $host {
            fn from(v:$native)->Self { Self { $($field:v.$field),+ } }
        }
    }
}
records!(
    exr_layout_options,
    LayoutOptions,
    width,
    height,
    margin,
    font_size,
    line_height,
    paragraph_spacing
);
records!(
    exr_reader_style,
    ReaderStyle,
    font_size,
    line_height,
    paragraph_spacing,
    top,
    right,
    bottom,
    left,
    letter_spacing
);
records!(
    exr_page, Page, start, end, line_start, line_count, box_start, box_count
);
records!(
    exr_line,
    Line,
    start,
    end,
    glyph_start,
    glyph_count,
    y,
    page,
    x,
    width,
    height
);
records!(
    exr_glyph,
    Glyph,
    start,
    end,
    codepoint,
    glyph,
    x,
    baseline,
    advance,
    size,
    page,
    node,
    color,
    flags,
    clip_left,
    clip_right,
    line_height,
    cluster_start,
    cluster_end,
    boundaries,
    font_index,
    offset_x,
    offset_y,
    bidi_level
);
records!(exr_text_position, TextPosition, part, offset);

impl From<LayoutBox> for exr_box {
    fn from(b: LayoutBox) -> Self {
        Self {
            kind: b.kind as _,
            node: b.node,
            page: b.page,
            resource: b.resource,
            start: b.start,
            end: b.end,
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
            border_width: b.border_width,
            background: b.background,
            border_color: b.border_color,
            flags: b.flags,
        }
    }
}
impl TryFrom<exr_box> for LayoutBox {
    type Error = Error;
    fn try_from(b: exr_box) -> Result<Self> {
        let kind = match b.kind {
            EXR_BOX_BLOCK => BoxKind::Block,
            EXR_BOX_IMAGE => BoxKind::Image,
            EXR_BOX_CELL => BoxKind::Cell,
            _ => return Err(Error::argument("Invalid box kind")),
        };
        Ok(Self {
            kind,
            node: b.node,
            page: b.page,
            resource: b.resource,
            start: b.start,
            end: b.end,
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
            border_width: b.border_width,
            background: b.background,
            border_color: b.border_color,
            flags: b.flags,
        })
    }
}
impl From<LayoutBlock> for exr_layout_block {
    fn from(b: LayoutBlock) -> Self {
        Self {
            kind: b.kind as _,
            node: b.node,
            start: b.start,
            end: b.end,
            page: b.page,
            line_start: b.line_start,
            line_count: b.line_count,
            chapter_index: b.chapter_index,
            starts_chapter: b.starts_chapter.into(),
        }
    }
}
pub(crate) unsafe fn font_arc(font: *mut exr_font) -> Result<Option<Arc<FontSet>>> {
    if font.is_null() {
        return Ok(None);
    }
    // SAFETY: the input is a live font handle for this operation.
    unsafe { Ok(Some(get(font)?.clone())) }
}
pub(crate) unsafe fn configuration(
    p: *const exr_layout_config,
) -> Result<(LayoutConfig, exr_control)> {
    use exreader_reflow::layout::resource_image_decoder;
    if p.is_null() {
        return Ok(Default::default());
    }
    // SAFETY: the configuration and CSS are read only during creation.
    let c = unsafe { *input(p)? };
    let direction = match c.direction {
        0 => Direction::Auto,
        1 => Direction::Ltr,
        2 => Direction::Rtl,
        _ => return Err(Error::argument("Invalid text direction")),
    };
    let decode_image: Option<ImageDecodeFn> = if let Some(decode) = c.decode_image {
        let free = c
            .release_image
            .ok_or_else(|| Error::argument("Image release callback is required"))?;
        // The engine invokes this closure on the calling thread, synchronously.
        let context = AtomicPtr::new(c.image_context);
        Some(resource_image_decoder(move |bytes, entry| {
            let mut arena = Arena::default();
            let resource = exr_resource {
                media_type: arena.string(&entry.media_type),
                id: arena.string(&entry.id),
                path: arena.string(&entry.path),
                properties: arena.string(&entry.properties),
            };
            let mut error = exr_error::default();
            let mut b = exr_bitmap::default();
            let ptr = context.load(Ordering::Relaxed);
            // SAFETY: host owns the image through release, even on decode failure.
            unsafe {
                let rc = decode(
                    ptr,
                    &resource,
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    &mut b,
                    &mut error,
                );
                let result = callback(rc, &error).and_then(|()| {
                    use exreader_core::bitmap::{Bitmap, PixelFormat};
                    use exreader_reflow::{MAX_IMAGE_DIM, MAX_IMAGE_PIXELS};
                    if b.pixels.is_null()
                        || b.channels != 4
                        || !(1..=MAX_IMAGE_DIM).contains(&b.width)
                        || !(1..=MAX_IMAGE_DIM).contains(&b.height)
                        || b.stride < b.width * 4
                        || u64::from(b.width) * u64::from(b.height) > MAX_IMAGE_PIXELS
                        || u64::from(b.height - 1) * u64::from(b.stride) + u64::from(b.width) * 4
                            > isize::MAX as u64
                    {
                        return Err(Error::argument(
                            "Image decoder returned invalid RGBA bitmap",
                        ));
                    }
                    let mut bitmap = Bitmap::new(b.width, b.height, PixelFormat::Rgba8)?;
                    // The host only promises active pixels, not initialized row padding.
                    for (row, dst) in bitmap
                        .pixels
                        .chunks_exact_mut(bitmap.stride as usize)
                        .enumerate()
                    {
                        // SAFETY: the checked last row bounds every offset. Input
                        // remains live until the release callback below.
                        let src = std::slice::from_raw_parts(
                            b.pixels.add(row * b.stride as usize),
                            dst.len(),
                        );
                        dst.copy_from_slice(src);
                    }
                    Ok(bitmap)
                });
                free(ptr, &mut b);
                result
            }
        }))
    } else {
        None
    };
    // SAFETY: the stylesheet, when supplied, is a live terminated UTF-8 string.
    let user_css = unsafe { optional(c.user_css)? }.map(str::to_owned);
    Ok((
        LayoutConfig {
            page: c.page.into(),
            user_css,
            document_css: c.document_css != 0,
            embedded_fonts: c.embedded_fonts != 0,
            direction,
            decode_image,
            hyphenator: None,
        },
        c.control,
    ))
}
fn defaults() -> exr_layout_config {
    exr_layout_config {
        page: LayoutOptions::default().into(),
        document_css: 1,
        embedded_fonts: 1,
        ..Default::default()
    }
}

pub(crate) struct LayoutHandle {
    pub(crate) layout: Arc<Layout>,
    host_font: *mut exr_font,
    local_font: OnceCell<*mut exr_font>,
    pages: OnceCell<Vec<exr_page>>,
    lines: OnceCell<Vec<exr_line>>,
    glyphs: OnceCell<Vec<exr_glyph>>,
    boxes: OnceCell<Vec<exr_box>>,
    blocks: OnceCell<Vec<exr_layout_block>>,
    paints: OnceCell<Vec<Vec<exr_paint>>>,
    images: OnceCell<Vec<(usize, exr_bitmap)>>,
    pub(crate) labels: OnceCell<Vec<std::ffi::CString>>,
}
impl Handle for exr_layout {
    type Data = LayoutHandle;
}
impl LayoutHandle {
    pub(crate) fn new(layout: Arc<Layout>, host_font: *mut exr_font) -> Self {
        Self {
            layout,
            host_font,
            local_font: OnceCell::new(),
            pages: OnceCell::new(),
            lines: OnceCell::new(),
            glyphs: OnceCell::new(),
            boxes: OnceCell::new(),
            blocks: OnceCell::new(),
            paints: OnceCell::new(),
            images: OnceCell::new(),
            labels: OnceCell::new(),
        }
    }
    fn font(&self) -> *mut exr_font {
        let Some(f) = self.layout.font() else {
            return null_mut();
        };
        // SAFETY: get checks the registry before accessing the serialized host
        // handle. If released or reused, expose the retained font under a new handle.
        if unsafe { get(self.host_font) }.is_ok_and(|host| Arc::ptr_eq(f, host)) {
            return self.host_font;
        }
        *self.local_font.get_or_init(|| give(f.clone()))
    }
}
impl Drop for LayoutHandle {
    fn drop(&mut self) {
        if let Some(p) = self.local_font.take() {
            // SAFETY: only the layout owns this borrowed font projection.
            unsafe { drop(take(p)) }
        }
    }
}
pub(crate) fn give_layout(layout: Layout, font: *mut exr_font) -> *mut exr_layout {
    give(LayoutHandle::new(Arc::new(layout), font))
}

unsafe fn positioned(p: *const exr_positioned_input) -> Result<PositionedInput> {
    // SAFETY: versioned input and its declared ranges stay live for this copy.
    unsafe {
        let v = versioned(p, &[size_of::<exr_positioned_input>()])?;
        let byte_budget = 64usize * 1024 * 1024;
        let total_bytes = v
            .page_count
            .checked_mul(size_of::<exr_positioned_page>())
            .and_then(|n| n.checked_add(v.glyph_count.checked_mul(size_of::<exr_glyph>())?))
            .and_then(|n| n.checked_add(v.line_count.checked_mul(size_of::<exr_line>())?))
            .and_then(|n| n.checked_add(v.box_count.checked_mul(size_of::<exr_box>())?))
            .and_then(|n| n.checked_add(v.paint_count.checked_mul(size_of::<exr_paint>())?));
        if total_bytes.is_none_or(|n| n > byte_budget) {
            return Err(Error::limit("Positioned layout input exceeds 64 MiB limit"));
        }
        let pages = slice(v.pages, v.page_count, 10_000)?
            .iter()
            .map(|p| PositionedPage {
                width: p.width,
                height: p.height,
                content: p.content.into(),
                paint_start: p.paint_start,
                paint_count: p.paint_count,
            })
            .collect();
        let glyphs = slice(v.glyphs, v.glyph_count, Limits::MAX_ITEMS)?
            .iter()
            .copied()
            .map(Into::into)
            .collect();
        let lines = slice(v.lines, v.line_count, Limits::MAX_ITEMS)?
            .iter()
            .copied()
            .map(Into::into)
            .collect();
        let boxes = slice(v.boxes, v.box_count, Limits::MAX_ITEMS)?
            .iter()
            .copied()
            .map(TryInto::try_into)
            .collect::<Result<Vec<_>>>()?;
        let mut paints = Vec::with_capacity(v.paint_count);
        for p in slice(v.paints, v.paint_count, Limits::MAX_ITEMS)? {
            let kind = match p.kind {
                EXR_PAINT_BOX => PaintKind::Box,
                EXR_PAINT_GLYPH => PaintKind::Glyph,
                _ => return Err(Error::argument("Invalid paint kind")),
            };
            paints.push(PaintCmd {
                kind,
                flags: p.flags,
                index: p.index,
            });
        }
        Ok(PositionedInput {
            pages,
            glyphs,
            lines,
            boxes,
            paints,
        })
    }
}

const _: crate::contracts::exr_layout_defaults = exr_layout_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_defaults() -> exr_layout_options {
    value(Default::default(), || Ok(LayoutOptions::default().into()))
}

const _: crate::contracts::exr_layout_config_defaults = exr_layout_config_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_config_defaults() -> exr_layout_config {
    value(Default::default(), || Ok(defaults()))
}

const _: crate::contracts::exr_reader_style_defaults = exr_reader_style_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_reader_style_defaults() -> exr_reader_style {
    value(Default::default(), || Ok(ReaderStyle::default().into()))
}

const _: crate::contracts::exr_reader_style_config = exr_reader_style_config;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_reader_style_config(
    style: *const exr_reader_style,
    width: f32,
    height: f32,
    scale: f32,
    config: *mut exr_layout_config,
    css: *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(config)?;
            if css.is_null() {
                return Err(Error::argument("Missing CSS buffer"));
            }
            *css = 0;
            let (cfg, text) = reader_style_config(
                &(*input(style)?).into(),
                width,
                height,
                scale,
                &LayoutConfig::default(),
            )?;
            if text.len() >= 1024 {
                return Err(Error::limit("CSS preferences too long"));
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), css.cast(), text.len());
            *css.add(text.len()) = 0;
            *o = exr_layout_config {
                page: cfg.page.into(),
                user_css: css,
                ..defaults()
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_layout_create = exr_layout_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_create(
    doc: *const exr_document,
    font: *mut exr_font,
    options: *const exr_layout_options,
    out: *mut *mut exr_layout,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let options = if options.is_null() {
                None
            } else {
                Some((*input(options)?).into())
            };
            let document = get(doc)?;
            let mut config = LayoutConfig::default();
            if let Some(page) = options {
                config.page = page;
            }
            document.configure_flow(&mut config);
            *p = give_layout(
                Layout::create_ex(&document.doc, font_arc(font)?, &config, None)?,
                font,
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_layout_create_ex = exr_layout_create_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_create_ex(
    doc: *const exr_document,
    font: *mut exr_font,
    config: *const exr_layout_config,
    out: *mut *mut exr_layout,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let (mut cfg, ctl) = configuration(config)?;
            let document = get(doc)?;
            document.configure_flow(&mut cfg);
            *p = give_layout(
                controlled(&ctl, |c| {
                    Layout::create_ex(&document.doc, font_arc(font)?, &cfg, c)
                })?,
                font,
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_layout_create_hyphenated = exr_layout_create_hyphenated;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_create_hyphenated(
    doc: *const exr_document,
    font: *mut exr_font,
    config: *const exr_layout_config,
    hyphenator: *mut exr_hyphenator,
    out: *mut *mut exr_layout,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let (mut cfg, ctl) = configuration(config)?;
            let document = get(doc)?;
            document.configure_flow(&mut cfg);
            if !hyphenator.is_null() {
                cfg.hyphenator = Some(get(hyphenator)?.dictionary.clone());
            }
            *p = give_layout(
                controlled(&ctl, |c| {
                    Layout::create_ex(&document.doc, font_arc(font)?, &cfg, c)
                })?,
                font,
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_layout_create_positioned = exr_layout_create_positioned;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_create_positioned(
    doc: *const exr_document,
    font: *mut exr_font,
    input: *const exr_positioned_input,
    config: *const exr_layout_config,
    out: *mut *mut exr_layout,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let (cfg, ctl) = configuration(config)?;
            let d = &get(doc)?.doc;
            *p = give_layout(
                controlled(&ctl, |c| {
                    Layout::create_positioned_for_document(
                        d,
                        font_arc(font)?,
                        positioned(input)?,
                        &cfg,
                        c,
                    )
                })?,
                font,
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_layout_free = exr_layout_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_free(layout: *mut exr_layout) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(layout));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_layout_memory_size = exr_layout_memory_size;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_memory_size(layout: *const exr_layout) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(layout)?.layout.memory_size())) }
}

const _: crate::contracts::exr_layout_font = exr_layout_font;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_font(layout: *const exr_layout) -> *mut exr_font {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(null_mut(), || Ok(get(layout)?.font())) }
}

const _: crate::contracts::exr_layout_page_structure = exr_layout_page_structure;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_page_structure(
    layout: *const exr_layout,
    page: usize,
) -> exr_page_structure {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(Default::default(), || {
            let s = get(layout)?.layout.page_structure(page);
            Ok(exr_page_structure {
                starts_chapter: s.starts_chapter.into(),
                contains_title: s.contains_title.into(),
                chapter_index: s.chapter_index,
                title_block_count: s.title_block_count,
            })
        })
    }
}

const _: crate::contracts::exr_layout_fixed_viewport = exr_layout_fixed_viewport;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_fixed_viewport(
    layout: *const exr_layout,
) -> exr_fixed_viewport {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(Default::default(), || {
            let s = get(layout)?.layout.fixed_viewport();
            Ok(exr_fixed_viewport {
                fixed: s.fixed.into(),
                source: s.source as _,
                width: s.width,
                height: s.height,
                scale: s.scale,
                x: s.x,
                y: s.y,
            })
        })
    }
}

const _: crate::contracts::exr_layout_page_kind = exr_layout_page_kind;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_page_kind(
    layout: *const exr_layout,
    page: usize,
) -> exr_page_kind {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(layout)?.layout.page_kind(page) as _)) }
}

const _: crate::contracts::exr_layout_writing_mode = exr_layout_writing_mode;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_writing_mode(layout: *const exr_layout) -> exr_writing_mode {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(layout)?.layout.writing_mode() as _)) }
}

const _: crate::contracts::exr_layout_page_at = exr_layout_page_at;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_page_at(
    layout: *const exr_layout,
    utf8_offset: usize,
) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(usize::MAX, || {
            Ok(get(layout)?
                .layout
                .page_at(utf8_offset)
                .unwrap_or(usize::MAX))
        })
    }
}

const _: crate::contracts::exr_layout_hit_test = exr_layout_hit_test;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_hit_test(
    layout: *const exr_layout,
    page: usize,
    x: f32,
    y: f32,
) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(usize::MAX, || {
            Ok(get(layout)?
                .layout
                .hit_test(page, x, y)
                .unwrap_or(usize::MAX))
        })
    }
}

const _: crate::contracts::exr_hit_test = exr_hit_test;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hit_test(
    layout: *const exr_layout,
    part: usize,
    page: usize,
    x: f32,
    y: f32,
    out: *mut exr_text_position,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            *o = exr_text_position {
                part: usize::MAX,
                offset: usize::MAX,
            };
            let l = &get(layout)?.layout;
            if !x.is_finite() || !y.is_finite() || page >= l.pages().len() {
                return Err(Error::argument("Invalid hit test"));
            }
            if let Some(pos) = l.hit_test_exact(part, page, x, y) {
                *o = pos.into()
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_layout_paints = exr_layout_paints;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_paints(
    layout: *const exr_layout,
    page: usize,
    count: *mut usize,
) -> *const exr_paint {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let h = get(layout)?;
            let all = h.paints.get_or_init(|| {
                (0..h.layout.pages().len())
                    .map(|i| {
                        h.layout
                            .paints(i)
                            .unwrap_or_default()
                            .iter()
                            .map(|p| exr_paint {
                                kind: p.kind as _,
                                flags: p.flags,
                                index: p.index,
                            })
                            .collect()
                    })
                    .collect()
            });
            let Some(s) = all.get(page) else {
                return Ok(null());
            };
            set(count, s.len());
            Ok(array_ptr(s))
        })
    }
}

const _: crate::contracts::exr_layout_image = exr_layout_image;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_image(
    layout: *const exr_layout,
    resource: usize,
) -> *const exr_bitmap {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            let h = get(layout)?;
            let images = h.images.get_or_init(|| {
                h.layout
                    .images()
                    .iter()
                    .map(|(id, b)| {
                        (
                            *id,
                            exr_bitmap {
                                width: b.width,
                                height: b.height,
                                stride: b.stride,
                                channels: b.channels,
                                pixels: b.pixels.as_ptr().cast_mut(),
                            },
                        )
                    })
                    .collect()
            });
            Ok(images
                .iter()
                .find(|(id, _)| *id == resource)
                .map_or(null(), |(_, b)| b as *const _))
        })
    }
}

const _: crate::contracts::exr_layout_pages = exr_layout_pages;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_pages(
    layout: *const exr_layout,
    count: *mut usize,
) -> *const exr_page {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let h = get(layout)?;
            let s = h
                .pages
                .get_or_init(|| h.layout.pages().iter().copied().map(Into::into).collect());
            set(count, s.len());
            Ok(array_ptr(s))
        })
    }
}

const _: crate::contracts::exr_layout_glyphs = exr_layout_glyphs;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_glyphs(
    layout: *const exr_layout,
    count: *mut usize,
) -> *const exr_glyph {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let h = get(layout)?;
            let s = h
                .glyphs
                .get_or_init(|| h.layout.glyphs().iter().copied().map(Into::into).collect());
            set(count, s.len());
            Ok(array_ptr(s))
        })
    }
}

const _: crate::contracts::exr_layout_lines = exr_layout_lines;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_lines(
    layout: *const exr_layout,
    count: *mut usize,
) -> *const exr_line {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let h = get(layout)?;
            let s = h
                .lines
                .get_or_init(|| h.layout.lines().iter().copied().map(Into::into).collect());
            set(count, s.len());
            Ok(array_ptr(s))
        })
    }
}

const _: crate::contracts::exr_layout_blocks = exr_layout_blocks;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_blocks(
    layout: *const exr_layout,
    count: *mut usize,
) -> *const exr_layout_block {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let h = get(layout)?;
            let s = h
                .blocks
                .get_or_init(|| h.layout.blocks().iter().copied().map(Into::into).collect());
            set(count, s.len());
            Ok(array_ptr(s))
        })
    }
}

const _: crate::contracts::exr_layout_boxes = exr_layout_boxes;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_layout_boxes(
    layout: *const exr_layout,
    count: *mut usize,
) -> *const exr_box {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let h = get(layout)?;
            let s = h
                .boxes
                .get_or_init(|| h.layout.boxes().iter().copied().map(Into::into).collect());
            set(count, s.len());
            Ok(array_ptr(s))
        })
    }
}
