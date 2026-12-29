// SPDX-License-Identifier: MIT
//! Validate variable font axes and preserve 16.16 precision through shaping.

use exreader_core::error::Status;
use exreader_reflow::{FontCoordinate, FontInput, FontSet, ShapeOptions};

const FONT: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/variable.ttf");

// The fixture has two 20-byte axis records followed by the Heavy instance.
fn fixture() -> (Vec<u8>, usize) {
    let record = FONT[12..]
        .as_chunks::<16>()
        .0
        .iter()
        .find(|r| &r[..4] == b"fvar")
        .unwrap();
    let table = u32::from_be_bytes(record[8..12].try_into().unwrap()) as usize;
    let start = table + usize::from(u16::from_be_bytes([FONT[table + 4], FONT[table + 5]]));
    assert_eq!(&FONT[start..start + 4], b"wght");
    assert_eq!(&FONT[start + 20..start + 24], b"wdth");
    (FONT.to_vec(), start)
}

fn weight(value: f64) -> FontCoordinate {
    FontCoordinate {
        font_index: 0,
        tag: u32::from_be_bytes(*b"wght"),
        value,
    }
}

#[test]
fn one_fixed_point_step_selects_the_heavy_glyph() {
    let (mut bytes, axis) = fixture();
    // Collapse the positive range to one 16.16 step. Both endpoints
    // round to 900 in f32, but must select different outlines.
    let upper = (900_i32 << 16) + 1;
    bytes[axis + 8..axis + 12].copy_from_slice(&(900_i32 << 16).to_be_bytes());
    bytes[axis + 12..axis + 16].copy_from_slice(&upper.to_be_bytes());
    bytes[axis + 44..axis + 48].copy_from_slice(&upper.to_be_bytes());
    let max = f64::from(upper) / 65_536.0;
    let input = FontInput::from_vec(bytes.clone(), 0);
    let named = FontInput::from_vec(bytes, 1 << 16);
    let base = FontSet::create_variable(std::slice::from_ref(&input), &[]).unwrap();
    assert_eq!(base.axes(0).unwrap()[0].maximum, max);
    let options = ShapeOptions {
        font_size: 100.0,
        ..Default::default()
    };
    assert_eq!(base.shape(0, "AV", &options).unwrap()[0].glyph, 2);
    for font in [
        FontSet::create_variable(std::slice::from_ref(&input), &[weight(max)]).unwrap(),
        FontSet::create_variable(&[named], &[]).unwrap(),
    ] {
        assert_eq!(font.axes(0).unwrap()[0].value, max);
        assert_eq!(font.normalized_coords(0).unwrap(), &[16384, 0]);
        let glyphs = font.shape(0, "AV", &options).unwrap();
        assert_eq!(glyphs[0].glyph, 4);
        assert!((glyphs[1].advance_x - 55.0).abs() < 0.03);
    }
    let err = FontSet::create_variable(&[input], &[weight(max + 0.25 / 65_536.0)]).unwrap_err();
    assert_eq!(err.status, Status::Argument);
}

#[test]
fn invalid_axis_records_are_font_errors_even_without_assignments() {
    for (offset, value) in [
        (0, [0; 4]),
        (20, *b"wght"),
        (4, (401_i32 << 16).to_be_bytes()),
        (12, (399_i32 << 16).to_be_bytes()),
    ] {
        let (mut bytes, axis) = fixture();
        bytes[axis + offset..axis + offset + 4].copy_from_slice(&value);
        let err = FontSet::create_variable(&[FontInput::from_vec(bytes, 0)], &[]).unwrap_err();
        assert_eq!(err.status, Status::Font);
    }
}

#[test]
fn zero_coordinate_tag_is_rejected_before_decoding_the_font() {
    let mut coord = weight(400.0);
    coord.tag = 0;
    let err = FontSet::create_variable(&[FontInput::from_vec(vec![0], 0)], &[coord]).unwrap_err();
    assert_eq!(err.status, Status::Argument);
}
