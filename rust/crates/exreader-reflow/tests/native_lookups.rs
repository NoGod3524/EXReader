// SPDX-License-Identifier: MIT

//! Glyphs, source ranges and positions which the C library reports for the
//! shared test fonts.

use exreader_core::text::Direction;
use exreader_reflow::text::{GLYPH_HIDDEN, GLYPH_MISSING, GLYPH_VERTICAL};
use exreader_reflow::{FontInput, FontSet, ShapeOptions, ShapedGlyph};
use std::path::Path;

type Expected = (usize, usize, u32, u32, [f32; 4]);

fn font(file: &str) -> FontSet {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    let folder = if file.ends_with("-real.ttf") {
        "wp7/fonts"
    } else {
        "shaping"
    };
    FontSet::open(root.join(folder).join(file)).unwrap()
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

#[test]
fn an_anchor_above_the_origin_still_follows_the_fitted_base() {
    // Each of these marks stands at the design origin of its base, which the
    // rounded advance in front of it has moved.
    let auto = options(20., Direction::Auto);
    let shape = |file, text| font(file).shape_sdk(0, text, &auto, false).unwrap();
    check(
        &shape("thai-real.ttf", "น้ำ"),
        &[
            (0, 9, 71, 0, width(13.)),
            (0, 9, 59, 0, [0., 0., -0.74, 0.]),
            (0, 9, 49, 0, [0., 0., -1.32, 0.]),
            (0, 9, 86, 0, width(8.)),
        ],
    );
    check(
        &shape("beng-real.ttf", "ব্রা"),
        &[
            (0, 12, 237, 0, width(12.)),
            (0, 12, 293, 0, [0., 0., -12.02, -1.38]),
            (0, 12, 348, 0, [0., 0., -0.08, 0.]),
            (0, 12, 59, 0, width(6.)),
        ],
    );
    // A mark within a ligature belongs to its first component.
    check(
        &shape("khmr-real.ttf", "ញ៉ាំ"),
        &[
            (0, 12, 254, 0, width(25.)),
            (0, 12, 115, 0, [0., 0., -9.42, -5.2]),
            (0, 12, 137, 0, [0., 0., 0.74, -0.58]),
        ],
    );
}

#[test]
fn columns_of_syllables_have_the_offsets_of_the_font_alone() {
    let run = font("thai-real.ttf")
        .shape_sdk(0, "ก่ำ", &options(20., Direction::Auto), true)
        .unwrap();
    let upright = |glyph, height: f32, x, y| (0, 9, glyph, GLYPH_VERTICAL, [0., -height, x, y]);
    check(
        &run,
        &[
            upright(29, 20., 0., 0.),
            upright(59, 0., 11.96, 20.),
            upright(44, 0., 11.38, 20.),
            upright(86, 20., 0., 0.),
        ],
    );
}

/// The shaping test font with a dagesh and a bet which contains one.
fn pointed(hebrew_rules: bool) -> FontSet {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/shaping/shaping.ttf");
    let mut data = std::fs::read(path).unwrap();
    let word = |data: &[u8], at: usize| usize::from(u16::from_be_bytes([data[at], data[at + 1]]));
    let table = |tag: &[u8; 4]| {
        let record = (0..word(&data, 4))
            .map(|i| 12 + 16 * i)
            .find(|&at| &data[at..at + 4] == tag)
            .unwrap();
        word(&data, record + 8) * 0x1_0000 + word(&data, record + 10)
    };
    let map = table(b"cmap") + 20;
    if hebrew_rules {
        // Give the script its own substitutions, without a rule to ligate
        // a dagesh across a vowel. Keep the script records in tag order.
        let gsub = table(b"GSUB");
        let scripts = gsub + word(&data, gsub + 4);
        let arab = (0..word(&data, scripts))
            .map(|i| scripts + 2 + i * 6)
            .find(|&at| &data[at..at + 4] == b"arab")
            .unwrap();
        data[arab..arab + 4].copy_from_slice(b"hebr");
    }
    let size = word(&data, map + 6);
    let mut replace = |from: usize, to: u16, glyph: Option<u16>| {
        let end = (0..size / 2).map(|i| map + 14 + 2 * i);
        let first = end.clone().find(|&at| word(&data, at + 2 + size) == from);
        let at = first.unwrap();
        data[at..at + 2].copy_from_slice(&to.to_be_bytes());
        data[at + 2 + size..at + 4 + size].copy_from_slice(&to.to_be_bytes());
        if let Some(glyph) = glyph {
            let delta = glyph.wrapping_sub(to).to_be_bytes();
            data[at + 2 + 2 * size..at + 4 + 2 * size].copy_from_slice(&delta);
        }
    };
    replace(0x307, 0x5bc, Some(17));
    replace(0x200c, 0xfb31, None);
    FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap()
}

#[test]
fn hebrew_substitutions_see_the_original_marks_in_order() {
    let face = pointed(true);
    let auto = options(20., Direction::Auto);
    let run = face.shape_sdk(0, "ב\u{5b0}\u{5bc}", &auto, false).unwrap();
    let found: Vec<_> = run.iter().map(|g| (g.start, g.end, g.glyph)).collect();
    assert_eq!(found, [(0, 6, 37), (0, 6, 0), (0, 6, 17)]);
}

#[test]
fn a_dot_without_an_anchor_joins_its_letter_across_a_vowel() {
    // The C library leaves the dot beside the letter if the vowel is in front
    // of it, which is the canonical order.
    let face = pointed(false);
    let auto = options(20., Direction::Auto);
    for text in ["ב\u{5b0}\u{5bc}", "ב\u{5bc}\u{5b0}"] {
        let run = face.shape_sdk(0, text, &auto, false).unwrap();
        let found: Vec<_> = run.iter().map(|g| (g.start, g.end, g.glyph)).collect();
        assert_eq!(found, [(0, 6, 35), (0, 6, 0)], "{text}");
    }
    // Another letter does not have such a form.
    let run = face.shape_sdk(0, "א\u{5bc}", &auto, false).unwrap();
    assert_eq!([run[0].glyph, run[1].glyph], [36, 17]);
}
