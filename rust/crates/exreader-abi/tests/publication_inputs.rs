// SPDX-License-Identifier: MIT
//! Public indexed book inputs and callback ownership.
use exreader_abi::{raw::*, *};
use std::{
    ffi::{CString, c_void},
    path::{Path, PathBuf},
    ptr::{dangling_mut, null, null_mut},
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
}

#[test]
fn document_formats_do_not_expand_the_publication_abi() {
    for (format, name) in [
        (EXR_HTML, "sample.html"),
        (EXR_DOCX, "sample.docx"),
        (EXR_TXT, "sample.txt"),
    ] {
        let path = fixture(name);
        let bytes = std::fs::read(&path).unwrap();
        let path = CString::new(path.to_str().unwrap()).unwrap();
        let mut error = exr_error::default();
        let mut book = dangling_mut();
        let mut doc = null_mut();
        // SAFETY: path, data and output slots live through the calls. A failed open clears the sentinel.
        unsafe {
            assert_eq!(
                exr_publication_open(path.as_ptr(), &mut book, &mut error),
                EXR_FORMAT,
                "{name}"
            );
            assert!(book.is_null());
            book = dangling_mut();
            assert_eq!(
                exr_publication_open_memory(
                    format,
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    &mut book,
                    &mut error
                ),
                EXR_FORMAT
            );
            assert!(book.is_null());
            assert_eq!(error.code, EXR_FORMAT);
            assert_eq!(
                exr_document_open(path.as_ptr(), &mut doc, &mut error),
                EXR_OK
            );
            let mut size = 0;
            assert!(!exr_document_text(doc, &mut size).is_null());
            assert!(size > 0);
            exr_document_free(doc);
        }
    }
}

#[test]
fn indexed_toc_reports_limits_and_clears_failed_outputs() {
    for name in ["structure-attrs.epub", "structure-nodes.epub"] {
        let bytes = std::fs::read(fixture(name)).unwrap();
        let mut book = null_mut();
        let mut error = exr_error::default();
        let mut entries = std::ptr::dangling();
        let mut count = 123;
        // SAFETY: the input remains readable and output slots are exclusive.
        unsafe {
            assert_eq!(
                exr_publication_open_memory_ex(
                    EXR_EPUB,
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    null(),
                    &mut book,
                    &mut error
                ),
                EXR_OK
            );
            assert_eq!(
                exr_publication_toc(book, &mut entries, &mut count, &mut error),
                EXR_LIMIT
            );
            assert!(entries.is_null());
            assert_eq!(count, 0);
            exr_publication_free(book);
        }
    }
}

struct Reader {
    data: Vec<u8>,
    releases: usize,
}

unsafe extern "C" fn read(
    context: *mut c_void,
    offset: u64,
    buffer: *mut c_void,
    size: usize,
) -> usize {
    // SAFETY: the caller retains Reader for the entire operation.
    let host = unsafe { &*context.cast::<Reader>() };
    let Some(bytes) = host.data.get(offset as usize..) else {
        return 0;
    };
    let n = size.min(bytes.len()).min(17);
    if n != 0 {
        // SAFETY: the SDK supplies a separate writable range of at least size bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast(), n) };
    }
    n
}

unsafe extern "C" fn release(context: *mut c_void) {
    // SAFETY: the host is alive and there are no concurrent accesses.
    unsafe { (*context.cast::<Reader>()).releases += 1 };
}

#[test]
fn source_accepts_epub_only_and_takes_ownership_on_success() {
    for (name, status) in [("sample.mobi", EXR_FORMAT), ("sample.epub", EXR_OK)] {
        let mut host = Reader {
            data: std::fs::read(fixture(name)).unwrap(),
            releases: 0,
        };
        let source = exr_source {
            size: host.data.len() as u64,
            read_at: Some(read),
            release: Some(release),
            context: std::ptr::addr_of_mut!(host).cast(),
            ..Default::default()
        };
        let mut error = exr_error::default();
        let mut book = dangling_mut();
        // SAFETY: the source and callback context outlive the publication.
        unsafe {
            assert_eq!(
                exr_publication_open_source(&source, &mut book, &mut error),
                status
            );
            assert_eq!(host.releases, 0);
            assert_eq!(book.is_null(), status != EXR_OK);
            if status == EXR_OK {
                exr_publication_free(book);
                assert_eq!(host.releases, 1);
            }
        }
    }
}

#[test]
fn indexed_format_precedes_empty_input_validation() {
    for (format, expected) in [
        (EXR_EPUB, EXR_ARGUMENT),
        (EXR_FB2, EXR_ARGUMENT),
        (EXR_MOBI, EXR_ARGUMENT),
        (EXR_HTML, EXR_FORMAT),
        (EXR_TXT, EXR_FORMAT),
        (exr_format::MAX, EXR_FORMAT),
    ] {
        let mut book = dangling_mut();
        let mut error = exr_error::default();
        // SAFETY: zero-length input has no readable range. Both output slots are writable.
        unsafe {
            assert_eq!(
                exr_publication_open_memory(format, null(), 0, &mut book, &mut error),
                expected
            );
        }
        assert!(book.is_null());
        assert_eq!(error.code, expected);
    }
}
