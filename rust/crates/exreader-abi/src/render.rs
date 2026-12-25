// SPDX-License-Identifier: MIT
use crate::{
    base::bitmap_owned,
    layout::{configuration, font_arc},
    layout_book::borrow_book,
    raw::*,
    support::*,
};
use exreader_core::error::Error;
use exreader_reflow::render::{publication_warmup, render_page_background};
use std::ffi::c_uint;

const _: crate::contracts::exr_publication_warmup = exr_publication_warmup;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_warmup(
    publication: *mut exr_publication,
    font: *mut exr_font,
    config: *const exr_layout_config,
    pages: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            if font.is_null() {
                return Err(Error::argument("Missing font"));
            }
            let (cfg, ctl) = configuration(config)?;
            let f = font_arc(font)?;
            controlled(&ctl, |c| {
                publication_warmup(
                    &mut borrow_book(publication)?.book,
                    f.as_ref(),
                    Some(&cfg),
                    pages,
                    c,
                )
            })
        })
    }
}

const _: crate::contracts::exr_render_page = exr_render_page;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_render_page(
    layout: *const exr_layout,
    font: *mut exr_font,
    page: usize,
    bitmap: *mut exr_bitmap,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(bitmap)?;
            let f = font_arc(font)?;
            let l = get(layout)?;
            *o = bitmap_owned(controlled(std::ptr::null(), |c| {
                render_page_background(&l.layout, f.as_deref(), page, 1, 0xffffffff, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_render_page_color = exr_render_page_color;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_render_page_color(
    layout: *const exr_layout,
    font: *mut exr_font,
    page: usize,
    bitmap: *mut exr_bitmap,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(bitmap)?;
            let f = font_arc(font)?;
            let l = get(layout)?;
            *o = bitmap_owned(controlled(std::ptr::null(), |c| {
                render_page_background(&l.layout, f.as_deref(), page, 4, 0xffffffff, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_render_page_ex = exr_render_page_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_render_page_ex(
    layout: *const exr_layout,
    font: *mut exr_font,
    page: usize,
    channels: c_uint,
    control: *const exr_control,
    out: *mut exr_bitmap,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            let f = font_arc(font)?;
            let l = get(layout)?;
            *o = bitmap_owned(controlled(control, |c| {
                render_page_background(&l.layout, f.as_deref(), page, channels, 0xffffffff, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_render_page_background = exr_render_page_background;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_render_page_background(
    layout: *const exr_layout,
    font: *mut exr_font,
    page: usize,
    channels: c_uint,
    background_rgba: u32,
    control: *const exr_control,
    out: *mut exr_bitmap,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            let f = font_arc(font)?;
            let l = get(layout)?;
            *o = bitmap_owned(controlled(control, |c| {
                render_page_background(&l.layout, f.as_deref(), page, channels, background_rgba, c)
            })?);
            Ok(())
        })
    }
}
