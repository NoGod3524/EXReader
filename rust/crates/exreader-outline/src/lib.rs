// SPDX-License-Identifier: MIT
//! Private C boundary used by the Python wheel to stream PDF bookmarks.

use exreader_core::error::{Error, Limits};
use exreader_core::source::FileSource;
use exreader_pdf::{PdfDocument, PdfOpenOptions, PdfSourceDocument, PdfSourceOptions};
use std::ffi::{CStr, CString, c_char, c_int};
use std::panic::catch_unwind;

/// Layout of the SDK error record. Linking exreader-abi would pull its
/// public exports into this private library.
#[repr(C)]
pub struct OutlineError {
    code: c_int,
    message: [c_char; 256],
}

type Sink = unsafe extern "C" fn(*const c_char, usize, usize) -> c_int;

/// Stream PDF bookmark titles, levels and page indexes to the Python binding.
///
/// # Safety
/// The caller supplies a valid NUL-terminated UTF-8 path, an optional writable
/// error slot and a synchronous callback. The callback may read the title only
/// during the call. It must return normally and may return zero to cancel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exreader_read_outline(
    path: *const c_char,
    sink: Option<Sink>,
    error: *mut OutlineError,
) -> c_int {
    let result = catch_unwind(|| {
        let sink = sink.ok_or_else(|| Error::argument("Missing PDF bookmark callback"))?;
        if path.is_null() {
            return Err(Error::argument("Missing PDF path"));
        }
        // SAFETY: the non-null path is borrowed through this call.
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|_| Error::encoding("Invalid UTF-8 PDF path"))?;
        if path.is_empty() {
            return Err(Error::argument("Empty PDF path"));
        }
        let options = PdfOpenOptions::default().host_fonts_only();
        let visit = |text: &str, level: usize, page: Option<usize>| {
            let title = CString::new(text).expect("decoded PDF titles contain no NULs");
            // SAFETY: title lives through the callback and no pointer escapes.
            unsafe { sink(title.as_ptr(), level, page.unwrap_or(usize::MAX)) != 0 }
        };
        let size = std::fs::metadata(path)
            .map_err(|e| Error::io(format!("Cannot open file: {e}")))?
            .len();
        if size > Limits::MAX_INPUT {
            let source = FileSource::open_with_limit(path, i32::MAX as u64)?;
            PdfSourceDocument::borrowed(&source, "", &options, PdfSourceOptions::default(), None)?
                .visit_bookmarks(visit)
        } else {
            PdfDocument::open_reader(path, &options, None)?.visit_bookmarks(visit)
        }
    })
    .unwrap_or_else(|_| Err(Error::format("PDF bookmark reader panicked")));
    let code = result.as_ref().err().map_or(0, |e| e.status as c_int);
    if !error.is_null() && error.is_aligned() {
        let message = result
            .err()
            .map_or([0; 256], |e| e.to_abi_message().map(|v| v as c_char));
        // SAFETY: the caller provided a writable, aligned error slot.
        unsafe { error.write(OutlineError { code, message }) };
    }
    code
}

#[cfg(test)]
mod tests;
