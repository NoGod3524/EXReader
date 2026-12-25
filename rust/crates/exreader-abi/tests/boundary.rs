// SPDX-License-Identifier: MIT
use exreader_abi::{raw::*, *};
use std::{
    ffi::{CStr, c_void},
    mem::MaybeUninit,
    ptr::{null, null_mut},
};

#[test]
fn outputs_are_initialized_and_handles_are_typed() {
    let mut e = MaybeUninit::uninit();
    let mut d = std::ptr::dangling_mut::<exr_document>();
    // SAFETY: the slots are exclusive. The bad pointer and lengths are output
    // sentinels or rejected by the API before any input slice is constructed.
    unsafe {
        assert_eq!(
            exr_document_open_memory(EXR_TXT, null(), 1, &mut d, e.as_mut_ptr()),
            EXR_ARGUMENT
        );
        assert!(d.is_null());
        let mut e = e.assume_init();
        assert_eq!(e.code, EXR_ARGUMENT);
        assert_ne!(e.message[0], 0);
        assert_eq!(
            exr_document_open_memory(EXR_TXT, null(), usize::MAX, &mut d, &mut e),
            EXR_LIMIT
        );
        let input = "first\n中文".as_bytes();
        assert_eq!(
            exr_document_open_memory(EXR_TXT, input.as_ptr().cast(), input.len(), &mut d, &mut e),
            EXR_OK
        );
        assert_eq!(e.code, EXR_OK);
        assert_eq!(e.message[0], 0);
        // The registry rejects a wrong opaque handle type before dereferencing it.
        exr_fixed_text_free(d.cast());
        let mut n = 0;
        let p = exr_document_text(d, &mut n);
        assert_eq!(CStr::from_ptr(p).to_bytes(), input);
        assert_eq!(n, input.len());
        let nodes = exr_document_nodes(d, &mut n);
        assert!(n > 0 && !nodes.is_null());
        assert_eq!(exr_document_text(d, null_mut()), p);
        assert_eq!(exr_document_nodes(d, null_mut()), nodes);
        exr_document_free(d);
        exr_document_free(null_mut());
    }
}

#[test]
fn length_delimited_snapshot_keeps_nul_and_owned_results() {
    let bytes = b"a\0bc";
    let r = exr_text_region {
        start: 1,
        end: 3,
        quad: [0., 0., 1., 0., 1., 1., 0., 1.],
        flags: 0,
    };
    let mut t = null_mut();
    let mut n = 0;
    let mut quote = exr_fixed_anchor::default();
    let mut selected = null_mut();
    // SAFETY: the source arrays and all output slots have the specified size
    // and live through the calls. Owned outputs are released by their SDK APIs.
    unsafe {
        assert_eq!(
            exr_fixed_text_create(
                bytes.as_ptr().cast(),
                bytes.len(),
                &r,
                1,
                null(),
                &mut t,
                null_mut()
            ),
            EXR_OK
        );
        let ptr = exr_fixed_text_string(t, &mut n);
        assert_eq!(
            std::slice::from_raw_parts(ptr.cast::<u8>(), n + 1),
            b"a\0bc\0"
        );
        assert_eq!(
            exr_fixed_anchor_create(c"id".as_ptr(), t, 1, 3, &mut quote, null_mut()),
            EXR_OK
        );
        assert_eq!(
            exr_fixed_text_select(t, 2, 3, null(), &mut selected, &mut n, null_mut()),
            EXR_OK
        );
        exr_fixed_text_free(t);
        assert_eq!(quote.exact_size, 2);
        assert_eq!(
            std::slice::from_raw_parts(quote.exact.cast::<u8>(), 2),
            b"\0b"
        );
        assert_eq!(n, 1);
        assert_eq!(((*selected).start, (*selected).end), (1, 3));
        exr_free(selected.cast());
        exr_fixed_anchor_free(&mut quote);
        assert!(quote.page_id.is_null());
        exr_fixed_anchor_free(&mut quote);
    }
}

unsafe extern "C" fn invalid_read(_: *mut c_void, _: u64, _: *mut c_void, n: usize) -> usize {
    n + 1
}
unsafe extern "C" fn stop(_: *mut c_void) -> i32 {
    1
}
#[test]
fn cancelled_source_does_not_attempt_a_bad_read() {
    let mut source = exr_source {
        size: 4,
        read_at: Some(invalid_read),
        ..Default::default()
    };
    let mut cursor = null_mut();
    // SAFETY: both callbacks are synchronous and ignore the context and buffer.
    unsafe {
        assert_eq!(
            exr_txt_cursor_create(&source, &mut cursor, null_mut()),
            EXR_IO
        );
        assert!(cursor.is_null());
        source.control.cancelled = Some(stop);
        assert_eq!(
            exr_txt_cursor_create(&source, &mut cursor, null_mut()),
            EXR_CANCELLED
        );
        assert!(cursor.is_null());
    }
}

#[test]
fn malformed_version_prefix_rejected_before_context_transfer() {
    unsafe extern "C" fn draw(
        _: *mut c_void,
        _: usize,
        _: *const f64,
        _: *const exr_draw_sink,
        _: *const exr_control,
        _: *mut exr_error,
    ) -> exr_status {
        EXR_OK
    }
    unsafe extern "C" fn release(ctx: *mut c_void) {
        // SAFETY: context points to the live counter below.
        unsafe { *ctx.cast::<u32>() += 1 }
    }
    #[repr(C)]
    struct Prefix {
        struct_size: usize,
        title: *const std::ffi::c_char,
        pages: *const exr_fixed_page,
        page_count: usize,
        draw: exr_fixed_draw_fn,
        context: *mut c_void,
        release: exr_context_release_fn,
    }
    let mut releases = 0_u32;
    let mut doc = null_mut();
    let mut v = Prefix {
        struct_size: size_of::<Prefix>() - 1,
        title: null(),
        pages: null(),
        page_count: 0,
        draw: Some(draw),
        context: (&raw mut releases).cast(),
        release: Some(release),
    };
    assert_eq!(
        size_of::<Prefix>(),
        std::mem::offset_of!(exr_fixed_input, text)
    );
    // SAFETY: this is the exact legacy required prefix, and the counter
    // remains live until the handle is released.
    unsafe {
        assert_eq!(
            exr_fixed_create((&raw const v).cast(), &mut doc, null_mut()),
            EXR_ARGUMENT
        );
        assert!(doc.is_null());
        assert_eq!(releases, 0);
        v.struct_size = size_of::<Prefix>();
        assert_eq!(
            exr_fixed_create((&raw const v).cast(), &mut doc, null_mut()),
            EXR_OK
        );
        assert_eq!(exr_fixed_page_count(doc), 0);
        exr_fixed_free(doc);
        assert_eq!(releases, 1);
    }
}

#[test]
fn source_ownership_and_solid_cache_follow_successful_open() {
    struct Watch {
        data: &'static [u8],
        reads: usize,
        body: usize,
        released: usize,
        fail: bool,
    }
    unsafe extern "C" fn read(ctx: *mut c_void, offset: u64, dst: *mut c_void, n: usize) -> usize {
        // SAFETY: this test lends the counter and the SDK provides n writable bytes.
        unsafe {
            let w = &mut *ctx.cast::<Watch>();
            w.reads += 1;
            if w.fail {
                return 0;
            }
            if offset == 32 {
                w.body += 1
            }
            let Some(s) = w.data.get(offset as usize..) else {
                return 0;
            };
            let len = s.len().min(n).min(5);
            std::ptr::copy_nonoverlapping(s.as_ptr(), dst.cast::<u8>(), len);
            len
        }
    }
    unsafe extern "C" fn release(ctx: *mut c_void) {
        // SAFETY: the watch is live until the end of this test.
        unsafe { (*ctx.cast::<Watch>()).released += 1 }
    }
    let data = include_bytes!("../../../../tests/fixtures/sevenz/lzma2-solid.7z");
    let mut watch = Watch {
        data,
        reads: 0,
        body: 0,
        released: 0,
        fail: true,
    };
    let source = exr_source {
        context: (&raw mut watch).cast(),
        size: data.len() as u64,
        read_at: Some(read),
        release: Some(release),
        ..Default::default()
    };
    let mut archive = null_mut();
    let mut bytes = null_mut();
    let mut size = 0;
    // SAFETY: callback storage stays live until the archive is released. Each
    // extracted member is owned independently and freed via exr_free.
    unsafe {
        assert_eq!(
            exr_sevenz_open_source(&source, null(), &mut archive, null_mut()),
            EXR_IO
        );
        assert!(archive.is_null());
        assert_eq!(watch.released, 0);
        watch.fail = false;
        assert_eq!(
            exr_sevenz_open_source(&source, null(), &mut archive, null_mut()),
            EXR_OK
        );
        assert!(watch.reads > 6);
        assert_eq!(watch.body, 0);
        watch.fail = true;
        assert_eq!(
            exr_sevenz_extract(archive, 1, &mut bytes, &mut size, null_mut()),
            EXR_IO
        );
        assert!(bytes.is_null());
        assert_eq!(size, 0);
        watch.fail = false;
        assert_eq!(
            exr_sevenz_extract(archive, 1, &mut bytes, &mut size, null_mut()),
            EXR_OK
        );
        assert_eq!(
            std::slice::from_raw_parts(bytes.cast::<u8>(), size),
            b"Single requested file.\n"
        );
        exr_free(bytes);
        let reads = watch.reads;
        assert_eq!(
            exr_sevenz_extract(archive, 0, &mut bytes, &mut size, null_mut()),
            EXR_OK
        );
        assert_eq!((watch.reads, watch.body), (reads, 1));
        assert!(size > 1024);
        exr_sevenz_free(archive);
        assert_eq!(watch.released, 1);
        exr_free(bytes);
    }
}
