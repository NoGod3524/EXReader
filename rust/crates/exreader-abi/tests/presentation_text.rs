// SPDX-License-Identifier: MIT
//! Fixed ABI distinguishes a missing text callback from an empty snapshot.
use exreader_abi::{raw::*, *};
use std::{
    ffi::c_void,
    fs,
    path::Path,
    ptr::{dangling_mut, null, null_mut},
};

struct Book(*mut exr_fixed_document);
impl Book {
    fn open(format: exr_format, file: &str) -> Self {
        let data = fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures")
                .join(file),
        )
        .unwrap();
        let mut doc = null_mut();
        // SAFETY: data is live for the synchronous copying open.
        unsafe {
            assert_eq!(
                exr_fixed_open_memory(
                    format,
                    data.as_ptr().cast(),
                    data.len(),
                    null(),
                    &mut doc,
                    null_mut()
                ),
                EXR_OK
            );
        }
        Self(doc)
    }
}
impl Drop for Book {
    fn drop(&mut self) {
        // SAFETY: this wrapper uniquely owns the fixed document.
        unsafe {
            exr_fixed_free(self.0);
        }
    }
}

#[test]
fn slides_have_no_text_provider() {
    for (format, file) in [
        (EXR_PPT, "ppt-text/hello.ppt"),
        (EXR_PPTX, "pptx-text/hello.pptx"),
    ] {
        let book = Book::open(format, file);
        let mut snapshot = dangling_mut();
        let mut region = exr_text_region {
            flags: 1,
            ..Default::default()
        };
        let mut cp = 42;
        let mut m = exr_search_match::default();
        // SAFETY: live document and distinct output slots for each call.
        unsafe {
            assert_eq!(
                exr_fixed_load_text(book.0, 0, null(), &mut snapshot, null_mut()),
                EXR_FORMAT
            );
            assert!(snapshot.is_null());
            snapshot = dangling_mut();
            assert_eq!(
                exr_fixed_page_text(book.0, 0, null(), &mut snapshot, null_mut()),
                EXR_UNSUPPORTED
            );
            assert!(snapshot.is_null());
            assert_eq!(
                exr_fixed_character_at(
                    book.0,
                    0,
                    15.,
                    18.,
                    null(),
                    &mut region,
                    &mut cp,
                    null_mut()
                ),
                EXR_UNSUPPORTED
            );
            assert_eq!(
                (region.start, region.end, region.flags, cp),
                (usize::MAX, usize::MAX, 0, 0)
            );
            assert_eq!(
                exr_document_search(book.0, 0, c"hello".as_ptr(), null(), &mut m, null_mut()),
                EXR_UNSUPPORTED
            );
            assert_eq!(
                [
                    m.start,
                    m.end,
                    m.start_page,
                    m.start_offset,
                    m.end_page,
                    m.end_offset
                ],
                [usize::MAX; 6]
            );
        }
    }
}

#[test]
fn empty_provider_still_returns_an_owned_legacy_snapshot() {
    let book = Book::open(EXR_CBZ, "comic.cbz");
    let mut snapshot = null_mut();
    let mut count = usize::MAX;
    // SAFETY: the returned snapshot is released after its borrowed text is queried.
    unsafe {
        assert_eq!(
            exr_fixed_load_text(book.0, 0, null(), &mut snapshot, null_mut()),
            EXR_OK
        );
        assert!(!snapshot.is_null());
        exr_fixed_text_string(snapshot, &mut count);
        assert_eq!(count, 0);
        exr_fixed_text_free(snapshot);
        assert_eq!(
            exr_fixed_page_text(book.0, 0, null(), &mut snapshot, null_mut()),
            EXR_NO_TEXT_LAYER
        );
        assert!(snapshot.is_null());
    }
}

struct Probe {
    doc: *mut exr_fixed_document,
    status: Option<exr_status>,
}
unsafe extern "C" fn cancel(ctx: *mut c_void) -> i32 {
    // SAFETY: this control is called synchronously while the probe is live.
    unsafe {
        let probe = &mut *ctx.cast::<Probe>();
        let mut snapshot = null_mut();
        probe.status = Some(exr_fixed_page_text(
            probe.doc,
            0,
            null(),
            &mut snapshot,
            null_mut(),
        ));
    }
    1
}

#[test]
fn missing_provider_validation_order_and_search_gate() {
    let book = Book::open(EXR_PPTX, "pptx-text/hello.pptx");
    let mut state = Probe {
        doc: book.0,
        status: None,
    };
    let ctl = exr_control {
        cancelled: Some(cancel),
        context: (&raw mut state).cast(),
        ..Default::default()
    };
    let mut snapshot = null_mut();
    let mut m = exr_search_match::default();
    let mut region = exr_text_region::default();
    let mut cp = 42;
    // SAFETY: the control and callback context outlive all calls and are accessed serially.
    unsafe {
        assert_eq!(
            exr_fixed_load_text(book.0, usize::MAX, &ctl, &mut snapshot, null_mut()),
            EXR_ARGUMENT
        );
        assert_eq!(
            exr_fixed_page_text(book.0, usize::MAX, &ctl, &mut snapshot, null_mut()),
            EXR_ARGUMENT
        );
        assert_eq!(
            exr_fixed_character_at(
                book.0,
                0,
                f64::NAN,
                0.,
                &ctl,
                &mut region,
                &mut cp,
                null_mut()
            ),
            EXR_ARGUMENT
        );
        assert_eq!(
            exr_fixed_load_text(book.0, 0, &ctl, &mut snapshot, null_mut()),
            EXR_FORMAT
        );
        assert_eq!(
            exr_fixed_page_text(book.0, 0, &ctl, &mut snapshot, null_mut()),
            EXR_UNSUPPORTED
        );
        assert_eq!(
            exr_document_search(book.0, 0, c"".as_ptr(), &ctl, &mut m, null_mut()),
            EXR_ARGUMENT
        );
        assert_eq!(
            exr_document_search(book.0, 0, c"\xff".as_ptr(), null(), &mut m, null_mut()),
            EXR_ENCODING
        );
        assert_eq!(state.status, None);
        assert_eq!(
            exr_document_search(book.0, 0, c"x".as_ptr(), &ctl, &mut m, null_mut()),
            EXR_CANCELLED
        );
        assert_eq!(state.status, Some(EXR_ARGUMENT));
        assert_eq!(
            exr_fixed_page_text(book.0, 0, null(), &mut snapshot, null_mut()),
            EXR_UNSUPPORTED
        );
    }
}
