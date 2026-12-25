// SPDX-License-Identifier: MIT
//! Exported font functions, called with the arguments of a C host.
use exreader_abi::{raw::*, *};
use std::{
    ffi::CString,
    ptr::{null, null_mut},
};

fn open(name: &str) -> *mut exr_font {
    let path = format!(
        "{}/../../../tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let path = CString::new(path).unwrap();
    let mut font = null_mut();
    // SAFETY: the path is terminated and the output slot is writable.
    unsafe {
        assert_eq!(exr_font_open(path.as_ptr(), &mut font, null_mut()), EXR_OK);
    }
    font
}

/// Shape "AV" and return the status and glyph count.
fn shape(font: *mut exr_font, options: &exr_shape_options) -> (exr_status, usize) {
    let mut glyphs = null_mut();
    let mut count = 0;
    // SAFETY: the text holds two bytes and the outputs are writable. The
    // returned array is released once.
    unsafe {
        let status = exr_shape(
            font,
            0,
            c"AV".as_ptr(),
            2,
            options,
            &mut glyphs,
            &mut count,
            null_mut(),
        );
        exr_free(glyphs.cast());
        (status, count)
    }
}

#[test]
fn cache_statistics_keep_the_declared_size_after_errors() {
    let font = open("shaping/shaping.ttf");
    let size = size_of::<exr_font_cache_stats>();
    let mut stats = exr_font_cache_stats {
        struct_size: 0,
        ..Default::default()
    };
    // SAFETY: the font stays alive until the last call, and `stats` is a
    // writable structure for each call.
    unsafe {
        let get = |font: *const exr_font, stats: *mut exr_font_cache_stats| {
            exr_font_cache_stats_get(font, stats, null_mut())
        };
        assert_eq!(get(font, &mut stats), EXR_ARGUMENT);
        stats.struct_size = size;
        assert_eq!(get(null(), &mut stats), EXR_ARGUMENT);
        assert_eq!(stats.struct_size, size);
        assert_eq!(get(font, null_mut()), EXR_ARGUMENT);
        assert_eq!(get(font, &mut stats), EXR_OK);
        assert_eq!((stats.shaping_requests, stats.glyph_requests), (0, 0));

        let mut options = exr_shape_defaults();
        assert_eq!(shape(font, &options), (EXR_OK, 2));
        assert_eq!(shape(font, &options), (EXR_OK, 2));
        let kern = exr_shape_feature {
            tag: u32::from_be_bytes(*b"kern"),
            value: 1,
        };
        options.features = &kern;
        options.feature_count = 1;
        assert_eq!(shape(font, &options), (EXR_OK, 2));

        assert_eq!(get(font, &mut stats), EXR_OK);
        assert_eq!(stats.struct_size, size);
        assert_eq!(
            [
                stats.shaping_requests,
                stats.shaping_hits,
                stats.shaping_misses,
                stats.shaping_bypasses,
                stats.shaping_evictions,
                stats.glyph_requests,
            ],
            [2, 1, 1, 1, 0, 0]
        );
        exr_font_free(font);
    }
}

#[test]
fn text_analysis_rejects_null_but_shaping_accepts_an_empty_run() {
    let font = open("shaping/shaping.ttf");
    // SAFETY: null inputs are the subject of the test. All outputs are
    // writable, and nothing is allocated when a call fails.
    unsafe {
        let mut boundaries = null_mut();
        assert_eq!(
            exr_text_analyze(null(), 0, &mut boundaries, null_mut()),
            EXR_ARGUMENT
        );
        assert!(boundaries.is_null());
        let mut bidi = null_mut();
        assert_eq!(
            exr_bidi_analyze(null(), 0, EXR_DIRECTION_AUTO, &mut bidi, null_mut()),
            EXR_ARGUMENT
        );
        assert!(bidi.is_null());
        let mut glyphs = null_mut();
        let mut count = 9;
        assert_eq!(
            exr_shape(
                font,
                0,
                null(),
                0,
                null(),
                &mut glyphs,
                &mut count,
                null_mut()
            ),
            EXR_OK
        );
        assert!(glyphs.is_null());
        assert_eq!(count, 0);
        exr_font_free(font);
    }
}
