// SPDX-License-Identifier: MIT

//! RTL placement from the native shaping engine using the shared test fonts.

use exreader_core::text::Direction;
use exreader_reflow::{FontSet, ShapeFeature, ShapeOptions, ShapedGlyph};
use std::path::Path;

fn font(file: &str) -> FontSet {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/shaping");
    FontSet::open(root.join(file)).unwrap()
}

fn position(g: &ShapedGlyph, advance: f32, x: f32, y: f32) {
    for (actual, expected) in [(g.advance_x, advance), (g.offset_x, x), (g.offset_y, y)] {
        assert!((actual - expected).abs() < 0.001, "{g:?}");
    }
}

#[test]
fn only_a_matching_anchor_moves_the_mark_from_its_pen() {
    let face = font("shaping.ttf");
    let mut options = ShapeOptions::new(20.);
    let run = face.shape(0, "بَلَا", &options).unwrap();
    assert_eq!(run.len(), 4);
    assert_eq!((run[1].glyph, run[1].start, run[1].end), (33, 0, 4));
    assert_eq!((run[2].glyph, run[3].glyph), (32, 33));
    assert_eq!((run[3].start, run[3].end), (4, 10));
    position(&run[1], 0., -6., 12.);
    position(&run[3], 0., 0., 0.);

    // The missing tanwin belongs to the ligature's full source span.
    let run = face.shape(0, "لا\u{64b}", &options).unwrap();
    assert_eq!(run.len(), 2);
    assert_eq!((run[0].glyph, run[1].glyph), (31, 0));
    assert_eq!((run[1].start, run[1].end), (0, 6));
    position(&run[1], 0., 0., 0.);

    // A second mark can attach to the first even if the first has no base anchor.
    let run = face.shape(0, "א\u{301}\u{307}", &options).unwrap();
    assert_eq!(run.len(), 3);
    position(&run[1], 0., 0., 0.);
    position(&run[2], 0., 1.6, 3.8);

    let off = [ShapeFeature {
        tag: u32::from_be_bytes(*b"mark"),
        value: 0,
    }];
    options.features = &off;
    let run = face.shape(0, "بَ\u{307}", &options).unwrap();
    position(&run[1], 0., 0., 0.);
    position(&run[2], 0., 1.6, 3.8);
}

#[test]
fn rtl_cursive_uses_visual_anchors_and_keeps_fractional_exits() {
    let face = font("line-boundary.ttf");
    let mut options = ShapeOptions {
        font_size: 31.,
        script: u32::from_be_bytes(*b"arab"),
        direction: Direction::Rtl,
        ..ShapeOptions::default()
    };
    let raw = face.shape_for_layout(0, "ببب", &options, false).unwrap();
    position(&raw[0], 17.98, -0.62, 4.34);
    let run = face.shape_sdk(0, "ببب", &options, false).unwrap();
    assert_eq!(run.len(), 3);
    for (g, id) in run.iter().zip([20, 21, 22]) {
        assert_eq!(g.glyph, id);
    }
    position(&run[0], 18.38, -0.62, 4.34);
    position(&run[1], 16.43, -0.62, 2.17);
    position(&run[2], 17.05, 0., 0.);

    let no_kern = [ShapeFeature {
        tag: u32::from_be_bytes(*b"kern"),
        value: 0,
    }];
    options.features = &no_kern;
    assert_eq!(face.shape_sdk(0, "ببب", &options, false).unwrap(), run);
    let no_cursive = [ShapeFeature {
        tag: u32::from_be_bytes(*b"curs"),
        value: 0,
    }];
    options.features = &no_cursive;
    for g in face.shape(0, "ببب", &options).unwrap() {
        position(&g, 19., 0., 0.);
    }
}

#[test]
fn a_mark_interrupts_only_the_cursive_pair_that_crosses_it() {
    let face = font("line-boundary.ttf");
    let run = face.shape(0, "ببَب", &ShapeOptions::new(31.)).unwrap();
    assert_eq!(run.len(), 4);
    position(&run[0], 18.38, -0.62, 2.17);
    position(&run[1], 17.05, 0., 0.);
    position(&run[2], 0., -7.75, 18.6);
    position(&run[3], 19., 0., 0.);
}
