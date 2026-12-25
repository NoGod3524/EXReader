// SPDX-License-Identifier: MIT
use exreader_abi::{raw::*, *};
use std::{
    ffi::{CString, c_void},
    ptr::{null, null_mut},
};

const TEXT: &[u8] = b"First paragraph of a short chapter.\n\nSecond paragraph.\n";

struct Host {
    pager: *mut exr_pager,
    publication: *mut exr_publication,
    session: *mut exr_session,
    polls: usize,
    loads: usize,
    released: usize,
}
impl Default for Host {
    fn default() -> Self {
        Self {
            pager: null_mut(),
            publication: null_mut(),
            session: null_mut(),
            polls: 0,
            loads: 0,
            released: 0,
        }
    }
}

/// Break the header rule on purpose: destroy whatever request is active.
unsafe extern "C" fn free_active(ctx: *mut c_void) -> i32 {
    // SAFETY: the host record outlives every handle using this callback.
    unsafe {
        let h = ctx.cast::<Host>();
        (*h).polls += 1;
        exr_pager_free((*h).pager);
        exr_session_free((*h).session);
        0
    }
}
unsafe extern "C" fn load(
    ctx: *mut c_void,
    _: usize,
    out: *mut *mut exr_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the SDK supplies both slots, and the text is a live byte range.
    unsafe {
        let h = ctx.cast::<Host>();
        (*h).loads += 1;
        exr_publication_free((*h).publication);
        exr_document_open_memory(EXR_TXT, TEXT.as_ptr().cast(), TEXT.len(), out, error)
    }
}
unsafe extern "C" fn release(ctx: *mut c_void) {
    // SAFETY: the host record outlives every handle using this callback.
    unsafe { (*ctx.cast::<Host>()).released += 1 }
}
unsafe extern "C" fn read(_: *mut c_void, offset: u64, dst: *mut c_void, n: usize) -> usize {
    let Some(s) = TEXT.get(offset as usize..) else {
        return 0;
    };
    let len = s.len().min(n);
    // SAFETY: the SDK provides n writable bytes, and len never exceeds them.
    unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), dst.cast::<u8>(), len) }
    len
}
unsafe extern "C" fn stop(_: *mut c_void) -> i32 {
    1
}

fn font() -> *mut exr_font {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/fixtures/fonts/primary.ttf"
    );
    let path = CString::new(path).unwrap();
    let mut font = null_mut();
    // SAFETY: the path is terminated and the output slot is exclusive.
    unsafe {
        assert_eq!(exr_font_open(path.as_ptr(), &mut font, null_mut()), EXR_OK);
    }
    font
}

#[test]
fn control_callback_cannot_free_its_active_pager() {
    let mut host = Host::default();
    let ctx = &raw mut host;
    let font = font();
    let mut doc = null_mut();
    let mut pager = null_mut();
    let mut page = null();
    // SAFETY: the document, font and host record outlive the pager.
    unsafe {
        assert_eq!(
            exr_document_open_memory(
                EXR_TXT,
                TEXT.as_ptr().cast(),
                TEXT.len(),
                &mut doc,
                null_mut()
            ),
            EXR_OK
        );
        let mut config = exr_layout_config_defaults();
        config.control.cancelled = Some(free_active);
        config.control.context = ctx.cast();
        assert_eq!(
            exr_pager_create(doc, font, &config, &mut pager, null_mut()),
            EXR_OK
        );
        (*ctx).pager = pager;
        (*ctx).polls = 0;
        assert_eq!(exr_pager_get(pager, 0, &mut page, null_mut()), EXR_OK);
        assert!((*ctx).polls > 0);
        // A freed handle reports zero cached pages and a null page array.
        assert_eq!(exr_pager_cached_count(pager), 1);
        let mut count = 0;
        assert!(!exr_layout_pages(page, &mut count).is_null());
        assert_eq!(count, 1);
        exr_pager_free(pager);
        assert_eq!(exr_pager_cached_count(pager), 0);
        exr_document_free(doc);
        exr_font_free(font);
    }
}

#[test]
fn callbacks_cannot_free_active_publication_or_session() {
    let mut host = Host::default();
    let ctx = &raw mut host;
    let font = font();
    let part = exr_part {
        id: c"one".as_ptr(),
        path: c"one.txt".as_ptr(),
        title: c"One".as_ptr(),
        in_reading_order: 1,
    };
    let input = exr_publication_input {
        title: c"Book".as_ptr(),
        parts: &part,
        part_count: 1,
        load: Some(load),
        context: ctx.cast(),
        release: Some(release),
        ..Default::default()
    };
    let mut book = null_mut();
    let mut doc = null_mut();
    let mut session = null_mut();
    let (mut view, mut layout) = (null(), null());
    // SAFETY: the font and host record outlive the publication and session.
    unsafe {
        assert_eq!(
            exr_publication_create(&input, &mut book, null_mut()),
            EXR_OK
        );
        (*ctx).publication = book;
        assert_eq!(exr_publication_load(book, 0, &mut doc, null_mut()), EXR_OK);
        assert_eq!((*ctx).loads, 1);
        (*ctx).publication = null_mut();
        exr_document_free(doc);
        let mut count = 0;
        assert!(!exr_publication_parts(book, &mut count).is_null());
        assert_eq!((count, (*ctx).released), (1, 0));

        let mut config = exr_layout_config_defaults();
        config.control.cancelled = Some(free_active);
        config.control.context = ctx.cast();
        assert_eq!(
            exr_session_create(book, font, &config, 1, &mut session, null_mut()),
            EXR_OK
        );
        // The session retains the provider after the public handle is gone.
        exr_publication_free(book);
        assert_eq!((*ctx).released, 0);
        (*ctx).session = session;
        (*ctx).polls = 0;
        assert_eq!(
            exr_session_get(session, 0, &mut view, &mut layout, null_mut()),
            EXR_OK
        );
        assert!((*ctx).polls > 0);
        assert_eq!(exr_session_cached(session), 1);
        assert!(!exr_document_text(view, null_mut()).is_null());
        assert!(!exr_layout_pages(layout, null_mut()).is_null());
        assert_eq!((*ctx).released, 0);
        exr_session_free(session);
        assert_eq!((*ctx).released, 1);
        exr_font_free(font);
    }
}

#[test]
fn txt_pager_takes_the_source_only_on_success() {
    let mut host = Host::default();
    let ctx = &raw mut host;
    let font = font();
    let source = exr_source {
        size: TEXT.len() as u64,
        read_at: Some(read),
        release: Some(release),
        context: ctx.cast(),
        ..Default::default()
    };
    let mut pager = std::ptr::dangling_mut::<exr_pager>();
    let mut page = null();
    // SAFETY: the font and host record outlive the pager. The initial pager
    // value is an output sentinel, which the call replaces before any use.
    unsafe {
        let mut config = exr_layout_config_defaults();
        config.control.cancelled = Some(stop);
        assert_eq!(
            exr_txt_pager_create(&source, font, &config, &mut pager, null_mut()),
            EXR_CANCELLED
        );
        assert!(pager.is_null());
        assert_eq!((*ctx).released, 0);
        config.control.cancelled = None;
        assert_eq!(
            exr_txt_pager_create(&source, font, &config, &mut pager, null_mut()),
            EXR_OK
        );
        assert_eq!(exr_pager_get(pager, 0, &mut page, null_mut()), EXR_OK);
        assert_eq!((*ctx).released, 0);
        exr_pager_free(pager);
        exr_pager_free(null_mut());
        assert_eq!((*ctx).released, 1);
        exr_font_free(font);
    }
}
