// SPDX-License-Identifier: MIT
//! Verify GPOS AnchorFormat2 contour point resolution, fallback and bounds checks.

use exreader_core::error::Status;
use exreader_reflow::{FontInput, FontSet, ShapeOptions};

const SHAPING: &[u8] = include_bytes!("../../../../tests/fixtures/shaping/shaping.ttf");

/// Rebuild `shaping.ttf` with a mutated GPOS table whose `base[1, 0]` (`'a'`,
/// glyph 8, contour points `(20,0),(480,0),(480,400),(20,400)`) points to an
/// appended Anchor table.
fn patch_base_a_anchor(anchor: &[u8]) -> Vec<u8> {
    let mut font = SHAPING.to_vec();
    let num_tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let gpos_rec = (0..num_tables)
        .map(|i| 12 + i * 16)
        .find(|&rec| &font[rec..rec + 4] == b"GPOS")
        .expect("GPOS table");
    let gpos_off =
        u32::from_be_bytes(font[gpos_rec + 8..gpos_rec + 12].try_into().unwrap()) as usize;
    let gpos_len =
        u32::from_be_bytes(font[gpos_rec + 12..gpos_rec + 16].try_into().unwrap()) as usize;
    let mut gpos = font[gpos_off..gpos_off + gpos_len].to_vec();

    let ll_off = u16::from_be_bytes([gpos[8], gpos[9]]) as usize;
    let lk_off = ll_off + u16::from_be_bytes([gpos[ll_off + 2], gpos[ll_off + 3]]) as usize;
    let st_off = lk_off + u16::from_be_bytes([gpos[lk_off + 6], gpos[lk_off + 7]]) as usize;
    let base_array = st_off + u16::from_be_bytes([gpos[st_off + 10], gpos[st_off + 11]]) as usize;
    let new_rel = u16::try_from(gpos.len() - base_array).expect("u16 anchor offset");
    // base[1, 0] is the second u16 after baseCount (1 class).
    gpos[base_array + 4..base_array + 6].copy_from_slice(&new_rel.to_be_bytes());
    gpos.extend_from_slice(anchor);

    let new_off = font.len().next_multiple_of(4);
    font.resize(new_off, 0);
    let new_len = gpos.len();
    font.extend_from_slice(&gpos);
    font[gpos_rec + 8..gpos_rec + 12].copy_from_slice(&(new_off as u32).to_be_bytes());
    font[gpos_rec + 12..gpos_rec + 16].copy_from_slice(&(new_len as u32).to_be_bytes());
    font
}

fn shape(
    point: Option<u16>,
    font_size: f32,
) -> exreader_core::error::Result<Vec<exreader_reflow::ShapedGlyph>> {
    let mut anchor = Vec::from([0, 2, 1, 44, 2, 188]); // Format 2, design point (300, 700).
    if let Some(index) = point {
        anchor.extend_from_slice(&index.to_be_bytes());
    }
    let fonts = FontSet::create(&[FontInput::from_vec(patch_base_a_anchor(&anchor), 0)])?;
    let options = ShapeOptions {
        font_size,
        ..Default::default()
    };
    fonts.shape(0, "a\u{0301}", &options)
}

#[test]
fn anchor_format2_uses_fitted_points_relative_to_the_glyph_origin() {
    // Measured with native exr_shape. The left edge sits at the origin
    // even though the first design point has x=20. At 19px the top fits
    // to y=8 rather than the design height of 7.6px.
    for (size, index, x, y) in [
        (20., 0, -10., 0.),
        (20., 1, -0.796_875, 0.),
        (20., 2, -0.796_875, 8.),
        (20., 3, -10., 8.),
        (19., 2, -1.265_625, 8.),
        (17.5, 2, -0.953_125, 7.),
    ] {
        let glyphs = shape(Some(index), size).unwrap();
        assert_eq!(glyphs.len(), 2);
        let mark = &glyphs[1];
        assert!(
            (mark.offset_x - x).abs() < 0.001 && (mark.offset_y - y).abs() < 0.001,
            "size {size} point {index}: {mark:?}"
        );
    }
}

#[test]
fn anchor_format2_out_of_range_point_falls_back_to_design_coords() {
    for point in [4, 99, u16::MAX] {
        let glyphs = shape(Some(point), 20.).unwrap();
        assert_eq!(glyphs.len(), 2);
        assert!((glyphs[1].offset_x + 4.).abs() < 0.01);
        assert!((glyphs[1].offset_y - 14.).abs() < 0.01);
    }
}

#[test]
fn anchor_format2_truncated_table_returns_font_error() {
    assert_eq!(shape(None, 20.).unwrap_err().status, Status::Font);
}
