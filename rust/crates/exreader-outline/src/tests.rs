// SPDX-License-Identifier: MIT
use super::*;
use exreader_core::error::Status;
use std::{cell::RefCell, path::Path, ptr};

thread_local! {
    static ITEMS:RefCell<Vec<(String,usize,usize)>>=const{RefCell::new(Vec::new())};
}

unsafe extern "C" fn collect(title: *const c_char, level: usize, page: usize) -> c_int {
    // SAFETY: the test invokes the callback only with a borrowed, terminated title.
    let text = unsafe { CStr::from_ptr(title) }
        .to_string_lossy()
        .into_owned();
    ITEMS.with_borrow_mut(|v| v.push((text, level, page)));
    1
}

unsafe extern "C" fn stop(_: *const c_char, _: usize, _: usize) -> c_int {
    0
}

fn sample() -> CString {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../bindings/python/tests/bookmarks.pdf");
    CString::new(path.to_str().expect("UTF-8")).expect("sample")
}

#[test]
fn borrowed_titles_are_copied_before_return() {
    let path = sample();
    // SAFETY: the path lives through the synchronous call and no error output is requested.
    let status = unsafe { exreader_read_outline(path.as_ptr(), Some(collect), ptr::null_mut()) };
    assert_eq!(status, 0);
    let items = ITEMS.take();
    assert_eq!(
        items,
        [
            ("Introduction".into(), 1, 0),
            ("第二章".into(), 2, 1),
            ("Named page".into(), 1, 1),
            ("External".into(), 1, usize::MAX),
        ]
    );
}

#[test]
fn callback_stop_and_argument_errors() {
    let path = sample();
    let mut error = OutlineError {
        code: 0,
        message: [0; 256],
    };
    // SAFETY: supplied path and output are live. Null callback and path are checked.
    unsafe {
        assert_eq!(
            exreader_read_outline(path.as_ptr(), Some(stop), &raw mut error),
            Status::Cancelled as c_int
        );
        assert_eq!(error.code, Status::Cancelled as c_int);
        assert_eq!(
            CStr::from_ptr(error.message.as_ptr()),
            c"PDF bookmark collection stopped"
        );
        assert_eq!(
            exreader_read_outline(ptr::null(), Some(stop), &raw mut error),
            Status::Argument as c_int
        );
        assert_eq!(
            exreader_read_outline(path.as_ptr(), None, ptr::null_mut()),
            Status::Argument as c_int
        );
        assert_eq!(
            exreader_read_outline(
                c"missing/does-not-exist.pdf".as_ptr(),
                Some(stop),
                &raw mut error
            ),
            Status::Io as c_int
        );
    }
}
