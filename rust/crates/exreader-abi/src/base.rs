// SPDX-License-Identifier: MIT
use crate::{raw::*, support::*};
use exreader_core::{
    bitmap::Bitmap,
    error::{Error, Limits, Result},
    viewport::{PageGeometry, Viewport},
};
use std::ffi::{c_char, c_void};

pub(crate) unsafe fn read_bitmap(p: *const exr_bitmap) -> Result<Bitmap> {
    // SAFETY: the bitmap and its declared buffer are readable during this call.
    unsafe {
        let b = input(p)?;
        let len = (b.stride as usize)
            .checked_mul(b.height as usize)
            .ok_or_else(|| Error::limit("Bitmap size overflow"))?;
        Bitmap::from_raw(
            b.width,
            b.height,
            b.stride,
            b.channels,
            slice(b.pixels, len, Limits::MAX_BITMAP_BYTES)?.to_vec(),
        )
    }
}
pub(crate) fn bitmap_owned(b: Bitmap) -> exr_bitmap {
    exr_bitmap {
        width: b.width,
        height: b.height,
        stride: b.stride,
        channels: b.channels,
        pixels: owned_slice(b.pixels),
    }
}

const _: crate::contracts::exr_version = exr_version;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_version() -> *const c_char {
    value(std::ptr::null(), || Ok(EXR_SDK_VERSION.as_ptr().cast()))
}

const _: crate::contracts::exr_abi_version = exr_abi_version;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_abi_version() -> u32 {
    value(0, || Ok(EXR_ABI_VERSION))
}

const _: crate::contracts::exr_free = exr_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_free(memory: *mut c_void) {
    value((), || {
        release(memory);
        Ok(())
    })
}

const _: crate::contracts::exr_metadata_free = exr_metadata_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_metadata_free(entries: *mut exr_metadata_entry, count: usize) {
    value((), || {
        let _ = count;
        release(entries);
        Ok(())
    })
}

const _: crate::contracts::exr_bitmap_free = exr_bitmap_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bitmap_free(bitmap: *mut exr_bitmap) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            let b = input(bitmap)?;
            release(b.pixels);
            set(bitmap, exr_bitmap::default());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_bitmap_write_png = exr_bitmap_write_png;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bitmap_write_png(
    bitmap: *const exr_bitmap,
    path: *const c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { status(error, || read_bitmap(bitmap)?.write_png(string(path)?)) }
}

const _: crate::contracts::exr_bitmap_write_bmp = exr_bitmap_write_bmp;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_bitmap_write_bmp(
    bitmap: *const exr_bitmap,
    path: *const c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { status(error, || read_bitmap(bitmap)?.write_bmp(string(path)?)) }
}

const _: crate::contracts::exr_viewport_create = exr_viewport_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_viewport_create(
    page: *const exr_page_geometry,
    scale: f64,
    out: *mut exr_viewport,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let p = input(page)?;
            let v = Viewport::new(
                &PageGeometry {
                    bounds: p.bounds,
                    unit_scale: p.unit_scale,
                    rotation: p.rotation,
                    y_down: p.y_down != 0,
                },
                scale,
            )?;
            *out = exr_viewport {
                width: v.width,
                height: v.height,
                matrix: v.matrix,
                inverse: v.inverse,
            };
            Ok(())
        })
    }
}
