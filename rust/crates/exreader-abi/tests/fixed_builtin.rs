// SPDX-License-Identifier: MIT
use exreader_abi::{raw::*, *};
use std::{
    ffi::c_void,
    ptr::{dangling_mut, null, null_mut},
};

const FIXTURE: &[u8] = include_bytes!("../../../../tests/fixtures/pdf-page-view.pdf");

unsafe extern "C" fn overreport(
    _: *mut c_void,
    _: u64,
    _: *mut c_void,
    n: usize,
    read: *mut usize,
) -> exr_status {
    // SAFETY: the SDK supplies a writable count. This deliberately violates
    // only the count contract, without writing to the host byte buffer.
    unsafe {
        *read = n + 1;
    }
    EXR_OK
}

#[test]
fn oversized_source_reply_is_io_and_clears_the_document() {
    let input = exr_byte_source {
        read: Some(overreport),
        size: FIXTURE.len() as u64,
        ..Default::default()
    };
    let mut doc = dangling_mut();
    let mut e = exr_error::default();
    // SAFETY: the input is live through this call, the output slots are exclusive.
    unsafe {
        assert_eq!(
            exr_fixed_open_source(EXR_PDF, &input, null(), &mut doc, &mut e),
            EXR_IO
        );
        assert!(doc.is_null());
        assert_eq!(e.code, EXR_IO);
    }
}

#[test]
fn pdf_memory_is_copied_and_bitmap_lives_beyond_document() {
    let mut bytes = FIXTURE.to_vec();
    let mut doc = null_mut();
    let mut e = exr_error::default();
    // SAFETY: owned SDK outputs have distinct slots and are released once.
    // The host drops its bytes immediately after the synchronous open.
    unsafe {
        assert_eq!(
            exr_fixed_open_memory(
                EXR_PDF,
                bytes.as_ptr().cast(),
                bytes.len(),
                null(),
                &mut doc,
                &mut e
            ),
            EXR_OK
        );
        bytes.fill(0);
        drop(bytes);
        assert_eq!(exr_fixed_page_count(doc), 7);
        let mut bitmap = exr_bitmap {
            width: 1,
            height: 2,
            pixels: dangling_mut(),
            ..Default::default()
        };
        assert_eq!(
            exr_fixed_render(doc, 6, 1., null(), &mut bitmap, &mut e),
            EXR_FORMAT
        );
        assert!(bitmap.pixels.is_null());
        assert_eq!((bitmap.width, bitmap.height), (0, 0));
        assert_eq!(
            exr_fixed_render(doc, 0, 1., null(), &mut bitmap, &mut e),
            EXR_OK
        );
        exr_fixed_free(doc);
        assert_eq!((bitmap.width, bitmap.height), (8, 4));
        assert!(!bitmap.pixels.is_null());
        assert_eq!(
            std::slice::from_raw_parts(bitmap.pixels, 4),
            &[0, 0, 255, 255]
        );
        exr_bitmap_free(&mut bitmap);
        assert!(bitmap.pixels.is_null());
    }
}
