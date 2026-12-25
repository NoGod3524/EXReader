// SPDX-License-Identifier: MIT

use exreader_abi::{raw::*, *};
use std::{ffi::c_void, ptr::null_mut};

struct Host {
    channels: u32,
    stride: u32,
    missing: bool,
    status: exr_status,
    releases: usize,
    pixels: [u8; 20],
}

unsafe extern "C" fn decode(
    ctx: *mut c_void,
    _: *const exr_resource,
    _: *const c_void,
    _: usize,
    out: *mut exr_bitmap,
    _: *mut exr_error,
) -> exr_status {
    // SAFETY: test storage and the engine's output slot live through release.
    unsafe {
        let host = &mut *ctx.cast::<Host>();
        *out = exr_bitmap {
            width: 2,
            height: 2,
            channels: host.channels,
            stride: host.stride,
            pixels: if host.missing {
                null_mut()
            } else {
                host.pixels.as_mut_ptr()
            },
        };
        host.status
    }
}
unsafe extern "C" fn release(ctx: *mut c_void, _: *mut exr_bitmap) {
    // SAFETY: callback context points at the test's live Host.
    unsafe {
        let host = &mut *ctx.cast::<Host>();
        host.releases += 1;
        host.pixels.fill(0);
    }
}

#[test]
fn custom_decoder_checks_rgba_and_copies_only_active_pixels() {
    let bytes = include_bytes!("../../../../tests/fixtures/layout-image.epub");
    let mut doc = null_mut();
    let mut err = exr_error::default();
    // SAFETY: the document and all output slots outlive each synchronous call.
    unsafe {
        assert_eq!(
            exr_document_open_memory(
                EXR_EPUB,
                bytes.as_ptr().cast(),
                bytes.len(),
                &mut doc,
                &mut err
            ),
            EXR_OK
        );
        for (channels, stride, missing, status, expected) in [
            (3, 12, false, EXR_OK, EXR_ARGUMENT),
            (1, 12, false, EXR_OK, EXR_ARGUMENT),
            (4, 7, false, EXR_OK, EXR_ARGUMENT),
            (4, 12, true, EXR_OK, EXR_ARGUMENT),
            (4, 12, false, EXR_MEMORY, EXR_MEMORY),
            (4, 12, false, EXR_FORMAT, EXR_OK),
            (4, 12, false, EXR_OK, EXR_OK),
        ] {
            let mut host = Host {
                channels,
                stride,
                missing,
                status,
                releases: 0,
                pixels: std::array::from_fn(|i| u8::try_from(i).expect("small index")),
            };
            let mut cfg = exr_layout_config_defaults();
            cfg.decode_image = Some(decode);
            cfg.release_image = Some(release);
            cfg.image_context = (&raw mut host).cast();
            let mut layout = std::ptr::dangling_mut();
            assert_eq!(
                exr_layout_create_ex(doc, null_mut(), &cfg, &mut layout, &mut err),
                expected
            );
            assert_eq!(host.releases, 1);
            if expected != EXR_OK {
                assert!(layout.is_null());
                continue;
            }
            let mut count = 0;
            let boxes = exr_layout_boxes(layout, &mut count);
            assert_eq!(count, 1);
            if status == EXR_FORMAT {
                assert_eq!((*boxes).flags, 1);
            } else {
                let image = exr_layout_image(layout, (*boxes).resource);
                assert!(!image.is_null());
                assert_eq!((*image).stride, 8);
                assert_eq!(
                    std::slice::from_raw_parts((*image).pixels, 16),
                    &[0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]
                );
            }
            exr_layout_free(layout);
        }
        exr_document_free(doc);
    }
}
