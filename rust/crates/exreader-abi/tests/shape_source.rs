// SPDX-License-Identifier: MIT
//! Public shaping exposes source clusters, not the internal layout marker.
use exreader_abi::{raw::*, *};
use std::{
    ffi::{CString, c_void},
    ptr::null_mut,
};

fn font(path: &str) -> *mut exr_font {
    let name = CString::new(format!("{}/../../../{path}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut f = null_mut();
    // SAFETY: the path is terminated and the output is writable.
    unsafe {
        assert_eq!(exr_font_open(name.as_ptr(), &mut f, null_mut()), EXR_OK);
    }
    f
}

fn shape(
    f: *mut exr_font,
    text: &str,
    opts: &exr_shape_options,
    vertical: bool,
) -> Vec<exr_shaped_glyph> {
    let mut out = null_mut();
    let mut count = 0;
    // SAFETY: the handle and inputs remain live until the SDK call returns.
    // A successful glyph buffer is copied before being freed exactly once.
    unsafe {
        let call = if vertical {
            exr_shape_vertical
        } else {
            exr_shape
        };
        assert_eq!(
            call(
                f,
                0,
                text.as_ptr().cast(),
                text.len(),
                opts,
                &mut out,
                &mut count,
                null_mut()
            ),
            EXR_OK
        );
        assert!(!out.is_null());
        let result = std::slice::from_raw_parts(out, count).to_vec();
        exr_free(out.cast());
        result
    }
}

#[test]
fn separate_marks_share_the_source_cluster_and_follow_the_fitted_base() {
    let f = font("bindings/assets/NotoSans-Regular.ttf");
    let opts = exr_shape_options {
        font_size: 42.,
        ..exr_shape_options::default()
    };
    for _ in 0..2 {
        let run = shape(f, "A\u{301} a\u{308} b\u{301}", &opts, false);
        assert_eq!(run.len(), 8);
        assert!(run.iter().all(|g| g.flags == 0));
        for (i, start, dx, dy) in [
            (0, 0, -2.22, 7.476),
            (3, 4, -12.156, 0.),
            (6, 8, -0.38, 9.408),
        ] {
            for g in &run[i..i + 2] {
                assert_eq!((g.start, g.end), (start, start + 3));
            }
            let mark = run[i + 1];
            assert!(mark.advance_x.abs() < 0.001);
            assert!(
                (mark.offset_x - dx).abs() < 0.001 && (mark.offset_y - dy).abs() < 0.001,
                "{mark:?}"
            );
        }
        let composed = shape(f, "\u{c1}", &opts, false);
        assert_eq!(composed.len(), 1);
        assert_ne!(composed[0].glyph, run[0].glyph);
    }
    let italic = u32::try_from(EXR_GLYPH_ITALIC).unwrap();
    let styled = exr_shape_options {
        style_flags: italic,
        ..opts
    };
    assert_eq!(shape(f, "A", &styled, false)[0].flags, italic);
    assert_eq!(
        shape(f, "A", &styled, true)[0].flags,
        italic | u32::try_from(EXR_GLYPH_VERTICAL).unwrap()
    );
    // SAFETY: the only handle is released after the synchronous calls.
    unsafe {
        exr_font_free(f);
    }
}

unsafe extern "C" fn stop(context: *mut c_void) -> i32 {
    // SAFETY: context points to a live counter supplied by the test.
    let counter = unsafe { &mut *context.cast::<usize>() };
    *counter += 1;
    i32::from(*counter >= 50)
}

#[test]
fn cancellation_during_a_long_run_leaves_no_glyph_buffer() {
    let f = font("bindings/assets/NotoSans-Regular.ttf");
    let mut calls = 0usize;
    let opts = exr_shape_options {
        font_size: 42.,
        control: exr_control {
            context: (&raw mut calls).cast(),
            cancelled: Some(stop),
            progress: None,
        },
        ..exr_shape_options::default()
    };
    let text = "a".repeat(2048);
    let mut out = null_mut();
    let mut count = usize::MAX;
    // SAFETY: the text and callback counter stay live and output slots are disjoint.
    unsafe {
        assert_eq!(
            exr_shape(
                f,
                0,
                text.as_ptr().cast(),
                text.len(),
                &opts,
                &mut out,
                &mut count,
                null_mut()
            ),
            EXR_CANCELLED
        );
        assert_eq!((calls, count), (50, 0));
        assert!(out.is_null());
        exr_font_free(f);
    }
}

#[test]
fn combining_marks_do_not_split_a_ligature_range() {
    let f = font("tests/fixtures/shaping/shaping.ttf");
    let options = exr_shape_options {
        font_size: 20.,
        script: u32::from_be_bytes(*b"latn"),
        direction: EXR_DIRECTION_LTR,
        ..exr_shape_options::default()
    };
    for (text, x) in [("fi\u{301}", -1.4), ("f\u{301}i", -7.)] {
        let run = shape(f, text, &options, false);
        assert_eq!(run.len(), 2);
        assert!(run.iter().all(|g| (g.start, g.end) == (0, text.len())));
        assert!((run[1].offset_x - x).abs() < 0.001);
        assert!((run[1].offset_y - 13.).abs() < 0.001);
    }
    // SAFETY: the font is no longer in use.
    unsafe {
        exr_font_free(f);
    }
}
