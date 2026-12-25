// SPDX-License-Identifier: MIT
use exreader_abi::{raw::*, *};
use std::{
    ffi::{CString, c_char, c_void},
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

#[test]
fn failed_cfi_queries_report_absent_locations() {
    let absent = |p: exr_cfi_point| (p.node, p.offset, p.side) == (usize::MAX, usize::MAX, 0);
    let bad = c"not a cfi".as_ptr();
    let (none, error) = (null(), null_mut());
    let zero = exr_cfi_point::default();
    let mut doc = null_mut();
    // SAFETY: every output slot is exclusive and the document stays live.
    unsafe {
        assert_eq!(
            exr_document_open_memory(EXR_TXT, TEXT.as_ptr().cast(), TEXT.len(), &mut doc, error),
            EXR_OK
        );

        let mut point = zero;
        let code = exr_document_cfi_path_resolve(doc, 0, bad, none, &mut point, error);
        assert_ne!(code, EXR_OK);
        assert!(absent(point));

        point = zero;
        let code = exr_document_cfi_point_at(doc, 0, usize::MAX, none, &mut point, error);
        assert_ne!(code, EXR_OK);
        assert!(absent(point));

        let mut offset = 0;
        let code = exr_document_cfi_point_offset(doc, 9, &zero, none, &mut offset, error);
        assert_ne!(code, EXR_OK);
        assert_eq!(offset, usize::MAX);

        point = zero;
        let mut chapter = 0;
        let code = exr_document_cfi_resolve(doc, bad, none, &mut chapter, &mut point, error);
        assert_ne!(code, EXR_OK);
        assert_eq!(chapter, usize::MAX);
        assert!(absent(point));

        let mut range = exr_cfi_range::default();
        let code = exr_document_cfi_range_resolve(doc, bad, none, &mut range, error);
        assert_ne!(code, EXR_OK);
        assert_eq!(
            (range.start_chapter, range.end_chapter),
            (usize::MAX, usize::MAX)
        );
        assert!(absent(range.start) && absent(range.end));

        point = zero;
        let code = exr_pager_cfi_resolve(null_mut(), bad, none, &mut point, error);
        assert_ne!(code, EXR_OK);
        assert!(absent(point));
        exr_document_free(doc);
    }
}

struct Sink {
    pager: *mut exr_pager,
    bytes: Vec<u8>,
    nested: exr_status,
    result: exr_status,
}
/// Misuse the active pager, which also writes the lent error slot.
unsafe extern "C" fn reentrant_sink(
    ctx: *mut c_void,
    text: *const c_char,
    n: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the sink record is live, and the SDK lends n readable bytes.
    unsafe {
        let s = &mut *ctx.cast::<Sink>();
        let mut page = null_mut();
        s.nested = exr_pager_next(s.pager, &mut page, error);
        s.bytes
            .extend_from_slice(std::slice::from_raw_parts(text.cast::<u8>(), n));
        s.result
    }
}

#[test]
fn text_sink_status_decides_after_a_rejected_nested_call() {
    let font = font();
    let mut doc = null_mut();
    let mut pager = null_mut();
    // SAFETY: the document, font and sink record outlive the pager.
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
        assert_eq!(
            exr_pager_create(doc, font, null(), &mut pager, null_mut()),
            EXR_OK
        );
        let mut sink = Sink {
            pager,
            bytes: Vec::new(),
            nested: EXR_OK,
            result: EXR_OK,
        };
        let ctx = &raw mut sink;
        let call = Some(reentrant_sink as _);
        let (none, error) = (null(), null_mut());
        let code = exr_pager_read_text(pager, 0, 5, call, ctx.cast(), none, error);
        assert_eq!(code, EXR_OK);
        assert_eq!((*ctx).nested, EXR_ARGUMENT);
        assert_eq!((*ctx).bytes, b"First");
        (*ctx).result = EXR_IO;
        let code = exr_pager_read_text(pager, 0, 5, call, ctx.cast(), none, error);
        assert_eq!(code, EXR_IO);
        exr_pager_free(pager);
        exr_document_free(doc);
        exr_font_free(font);
    }
}

#[test]
fn unusable_page_options_are_rejected_before_loading() {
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
        parts: &part,
        part_count: 1,
        load: Some(load),
        context: ctx.cast(),
        release: Some(release),
        ..Default::default()
    };
    let mut book = null_mut();
    // SAFETY: the font and host record outlive the publication. The initial
    // session value is an output sentinel, which each call replaces.
    unsafe {
        assert_eq!(
            exr_publication_create(&input, &mut book, null_mut()),
            EXR_OK
        );
        let edits: [fn(&mut exr_layout_options); 7] = [
            |p| p.width = f32::NAN,
            |p| p.margin = p.width,
            |p| p.font_size = 3.0,
            |p| p.font_size = 257.0,
            |p| p.line_height = 0.0,
            |p| p.paragraph_spacing = 1_025.0,
            |p| p.height = 2.0 * p.margin + p.font_size,
        ];
        for (i, edit) in edits.iter().enumerate() {
            let mut config = exr_layout_config_defaults();
            edit(&mut config.page);
            let mut session = std::ptr::dangling_mut::<exr_session>();
            let code = exr_session_create(book, font, &config, 1, &mut session, null_mut());
            assert_eq!(code, EXR_ARGUMENT, "case {i}");
            assert!(session.is_null());
        }
        assert_eq!((*ctx).loads, 0);
        exr_publication_free(book);
        assert_eq!((*ctx).released, 1);
        exr_font_free(font);
    }
}

#[test]
fn oversized_part_title_leaves_the_provider_with_the_host() {
    let mut host = Host::default();
    let ctx = &raw mut host;
    let title = CString::new(vec![b'x'; 65_537]).unwrap();
    let part = exr_part {
        id: c"one".as_ptr(),
        path: c"one.txt".as_ptr(),
        title: title.as_ptr(),
        in_reading_order: 1,
    };
    let input = exr_publication_input {
        parts: &part,
        part_count: 1,
        load: Some(load),
        context: ctx.cast(),
        release: Some(release),
        ..Default::default()
    };
    let mut book = std::ptr::dangling_mut::<exr_publication>();
    // SAFETY: the directory and host record are live. The initial handle is an
    // output sentinel, which the call replaces.
    unsafe {
        assert_eq!(
            exr_publication_create(&input, &mut book, null_mut()),
            EXR_LIMIT
        );
        assert!(book.is_null());
        assert_eq!(((*ctx).loads, (*ctx).released), (0, 0));
    }
}

#[test]
fn session_cache_preserves_resident_handle_identities() {
    let mut host = Host::default();
    let ctx = &raw mut host;
    let font = font();
    let parts = [
        exr_part {
            id: c"p0".as_ptr(),
            path: c"p0.txt".as_ptr(),
            title: c"Zero".as_ptr(),
            in_reading_order: 1,
        },
        exr_part {
            id: c"p1".as_ptr(),
            path: c"p1.txt".as_ptr(),
            title: c"One".as_ptr(),
            in_reading_order: 1,
        },
    ];
    let input = exr_publication_input {
        title: c"Book".as_ptr(),
        parts: parts.as_ptr(),
        part_count: parts.len(),
        load: Some(load),
        context: ctx.cast(),
        release: Some(release),
        ..Default::default()
    };
    let mut book = null_mut();
    let mut session = null_mut();
    let (mut d0, mut l0) = (null(), null());
    let (mut d1, mut l1) = (null(), null());
    let (mut d0_again, mut l0_again) = (null(), null());
    // SAFETY: the font and host record outlive the publication and session.
    unsafe {
        assert_eq!(
            exr_publication_create(&input, &mut book, null_mut()),
            EXR_OK
        );
        let config = exr_layout_config_defaults();
        assert_eq!(
            exr_session_create(book, font, &config, 2, &mut session, null_mut()),
            EXR_OK
        );
        assert_eq!(
            exr_session_get(session, 0, &mut d0, &mut l0, null_mut()),
            EXR_OK
        );
        assert_eq!(
            exr_session_get(session, 1, &mut d1, &mut l1, null_mut()),
            EXR_OK
        );
        assert_eq!(
            exr_session_get(session, 0, &mut d0_again, &mut l0_again, null_mut()),
            EXR_OK
        );
        assert_eq!((d0, l0), (d0_again, l0_again));
        assert_ne!((d0, l0), (d1, l1));
        assert_eq!((*ctx).loads, 2);
        exr_session_free(session);
        exr_publication_free(book);
        assert_eq!((*ctx).released, 1);
        exr_font_free(font);
    }
}
