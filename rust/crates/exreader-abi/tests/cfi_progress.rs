// SPDX-License-Identifier: MIT
//! Cancellation between assertion lookup and UTF-16 position remapping.
use exreader_abi::{raw::*, *};
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};

unsafe extern "C" fn progress(context: *mut c_void, stage: exr_stage, done: u64, total: u64) {
    if stage == EXR_STAGE_READ && done == 1 && total == 0 {
        // SAFETY: this call is synchronous and context is the live counter.
        unsafe {
            *context.cast::<usize>() += 1;
        }
    }
}
unsafe extern "C" fn cancelled(context: *mut c_void) -> i32 {
    // SAFETY: context is the same counter used by progress.
    unsafe { i32::from(*context.cast::<usize>() > 1) }
}

#[test]
fn correction_cancelled_during_remap_leaves_no_point() {
    let html =
        b"<html><head><title>Doc</title></head><body><p>left<em>right</em></p></body></html>";
    let mut doc = null_mut();
    let mut passes = 0usize;
    let control = exr_control {
        context: (&raw mut passes).cast(),
        cancelled: Some(cancelled),
        progress: Some(progress),
    };
    let mut point = exr_cfi_point::default();
    let path = c"/4/2/1:0[left,right]";
    // SAFETY: inputs and callback state outlive these calls, outputs are disjoint.
    unsafe {
        assert_eq!(
            exr_document_open_memory(
                EXR_HTML,
                html.as_ptr().cast(),
                html.len(),
                &mut doc,
                null_mut()
            ),
            EXR_OK
        );
        assert_eq!(
            exr_document_cfi_path_resolve(doc, 0, path.as_ptr(), &control, &mut point, null_mut()),
            EXR_CANCELLED
        );
        assert_eq!(passes, 2);
        assert_eq!((point.node, point.offset), (usize::MAX, usize::MAX));
        assert_eq!(
            exr_document_cfi_path_resolve(doc, 0, path.as_ptr(), null(), &mut point, null_mut()),
            EXR_OK
        );
        assert_eq!(point.offset, 4);
        exr_document_free(doc);
    }
}
