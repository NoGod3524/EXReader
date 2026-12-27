// SPDX-License-Identifier: MIT

//! Heights of glyphs in a font with TrueType programs, as measured by the C
//! library in the same copies of a test font.

use exreader_reflow::{FontInput, FontSet, ShapeOptions};
use std::path::Path;

/// The vertical test font with a control program and a height of 0.87 em.
fn font(program: [u8; 4]) -> FontSet {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/fonts/vertical-plain.ttf");
    let mut data = std::fs::read(path).unwrap();
    let count = usize::from(u16::from_be_bytes([data[4], data[5]]));
    let mut table = |tag: [u8; 4], renamed: [u8; 4]| {
        let entry = (0..count)
            .map(|i| 12 + 16 * i)
            .find(|&at| data[at..at + 4] == tag);
        let at = entry.unwrap();
        data[at..at + 4].copy_from_slice(&renamed);
        let word = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        word(at + 8)..word(at + 8) + word(at + 12)
    };
    let prep = table(*b"post", *b"prep");
    let vmtx = table(*b"vmtx", *b"vmtx");
    data[prep.clone()].fill(0);
    data[prep.start..prep.start + 4].copy_from_slice(&program);
    data[vmtx.start..vmtx.start + 2].copy_from_slice(&870u16.to_be_bytes());
    FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap()
}

fn heights(font: &FontSet, size: f32) -> Vec<f32> {
    let run = font.shape_sdk(0, "甲 A", &ShapeOptions::new(size), true);
    run.unwrap().iter().map(|g| -g.advance_y).collect()
}

#[test]
fn native_cleartype_rounds_both_origins_of_an_outline() {
    // Push 4 and 3, then execute INSTCTRL.
    let native = font([0xb1, 4, 3, 0x8e]);
    let compatible = font([0; 4]);
    for (size, own, common) in [
        (12., [11., 10., 10.], 10.),
        (15., [13., 13., 14.], 13.),
        (18., [15., 16., 16.], 16.),
        (19., [16., 17., 16.], 17.),
        (24., [21., 21., 21.], 21.),
    ] {
        assert_eq!(heights(&native, size), own, "{size}");
        assert_eq!(heights(&compatible, size), [common; 3], "{size}");
    }
}
