// SPDX-License-Identifier: MIT

//! Glyphs, source ranges and positions which the C library reports for the
//! shared test fonts.

use exreader_core::text::Direction;
use exreader_reflow::text::{GLYPH_HIDDEN, GLYPH_MISSING, GLYPH_VERTICAL};
use exreader_reflow::{FontSet, ShapeOptions, ShapedGlyph};
use std::path::Path;

type Expected = (usize, usize, u32, u32, [f32; 4]);

fn font(file: &str) -> FontSet {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/shaping");
    FontSet::open(root.join(file)).unwrap()
}

fn check(run: &[ShapedGlyph], expected: &[Expected]) {
    assert_eq!(run.len(), expected.len(), "{run:?}");
    for (g, &(start, end, glyph, flags, values)) in run.iter().zip(expected) {
        assert_eq!(
            (g.start, g.end, g.glyph, g.flags),
            (start, end, glyph, flags),
            "{run:?}"
        );
        let actual = [g.advance_x, g.advance_y, g.offset_x, g.offset_y];
        for (a, b) in actual.into_iter().zip(values) {
            assert!((a - b).abs() < 0.001, "{run:?}");
        }
    }
}

fn options(size: f32, direction: Direction) -> ShapeOptions<'static> {
    ShapeOptions {
        font_size: size,
        direction,
        ..ShapeOptions::default()
    }
}

fn width(advance: f32) -> [f32; 4] {
    [advance, 0., 0., 0.]
}

#[test]
fn controls_keep_their_glyphs_and_join_ligatures() {
    let face = font("shaping.ttf");
    let auto = options(20., Direction::Auto);
    let shape = |text| face.shape_sdk(0, text, &auto, false).unwrap();
    // The joiner is transparent, while the non-joiner separates the letters.
    check(
        &shape("ل\u{200d}ا"),
        &[
            (0, 7, 31, 0, width(14.)),
            (0, 7, 34, GLYPH_HIDDEN, width(0.)),
        ],
    );
    check(
        &shape("ل\u{200c}ا"),
        &[
            (0, 5, 24, 0, width(12.)),
            (0, 5, 35, GLYPH_HIDDEN, width(0.)),
            (5, 7, 29, 0, width(8.)),
        ],
    );
    check(
        &shape("\u{200d}ب\u{34f}"),
        &[
            (0, 3, 34, GLYPH_HIDDEN, width(0.)),
            (3, 7, 22, 0, width(12.)),
            (3, 7, 0, GLYPH_HIDDEN, width(0.)),
        ],
    );
    check(
        &shape("AV\u{200d}A f\u{200d}i"),
        &[
            (0, 1, 2, 0, width(10.)),
            (1, 5, 3, 0, width(12.)),
            (1, 5, 34, GLYPH_HIDDEN, width(0.)),
            (5, 6, 2, 0, width(12.)),
            (6, 7, 1, 0, width(5.)),
            (7, 12, 7, 0, width(9.)),
            (7, 12, 34, GLYPH_HIDDEN, width(0.)),
        ],
    );
}

#[test]
fn a_missing_mark_does_not_separate_a_ligature() {
    let face = font("shaping.ttf");
    let auto = options(20., Direction::Auto);
    check(
        &face.shape_sdk(0, "ل\u{64b}ا", &auto, false).unwrap(),
        &[
            (0, 6, 31, 0, width(14.)),
            (0, 6, 0, GLYPH_MISSING, width(0.)),
        ],
    );
}

#[test]
fn marks_keep_the_order_of_the_source() {
    let face = font("shaping.ttf");
    let auto = options(20., Direction::Auto);
    // The tanwin has a lower combining class than the dot in front of it.
    check(
        &face
            .shape_sdk(0, "ب\u{307}\u{64b}\u{301}", &auto, false)
            .unwrap(),
        &[
            (0, 8, 19, 0, width(12.)),
            (0, 8, 17, 0, width(0.)),
            (0, 8, 0, GLYPH_MISSING, width(0.)),
            (0, 8, 15, 0, [0., 0., -6., 12.]),
        ],
    );
}

#[test]
fn a_direction_changes_neither_the_glyphs_nor_their_order() {
    let face = font("shaping.ttf");
    let ltr = options(20., Direction::Ltr);
    check(
        &face.shape_sdk(0, "لا", &ltr, false).unwrap(),
        &[(0, 4, 31, 0, width(14.))],
    );
    // The caller mirrors the text of a run with an odd level.
    let rtl = options(20., Direction::Rtl);
    check(
        &face.shape_sdk(0, "(א)", &rtl, false).unwrap(),
        &[
            (0, 1, 39, 0, width(10.)),
            (1, 3, 36, 0, width(10.)),
            (3, 4, 40, 0, width(10.)),
        ],
    );
    let run = font("line-boundary.ttf")
        .shape_sdk(0, "ببب", &options(31., Direction::Ltr), false)
        .unwrap();
    check(
        &run,
        &[
            (0, 2, 20, 0, width(17.05)),
            (2, 4, 21, 0, [16.43, 0., -0.62, 2.17]),
            (4, 6, 22, 0, [18.38, 0., -0.62, 4.34]),
        ],
    );
}

#[test]
fn columns_use_the_joining_forms_and_anchors() {
    let auto = options(20., Direction::Auto);
    let height = |advance: f32| [0., -advance, 0., 0.];
    check(
        &font("shaping.ttf").shape_sdk(0, "لاَ", &auto, true).unwrap(),
        &[
            (0, 6, 31, GLYPH_VERTICAL, height(20.)),
            (0, 6, 33, GLYPH_VERTICAL, height(0.)),
        ],
    );
    check(
        &font("line-boundary.ttf")
            .shape_sdk(0, "بَب", &options(31., Direction::Auto), true)
            .unwrap(),
        &[
            (0, 4, 20, GLYPH_VERTICAL, height(31.)),
            (0, 4, 33, GLYPH_VERTICAL, [0., 0., 9.3, 49.6]),
            (4, 6, 22, GLYPH_VERTICAL, height(31.)),
        ],
    );
}

#[test]
fn a_missing_letter_is_built_from_its_parts() {
    // The C library reports a missing glyph here.
    let face = font("shaping.ttf");
    let auto = options(20., Direction::Auto);
    let run = face.shape_sdk(0, "\u{c1}", &auto, false).unwrap();
    check(
        &run,
        &[(0, 2, 2, 0, width(12.)), (0, 2, 15, 0, [0., 0., -5., 16.])],
    );
}
