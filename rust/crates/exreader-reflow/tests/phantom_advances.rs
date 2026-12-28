// SPDX-License-Identifier: MIT
//! A TrueType advance is the difference of two scaled points, the first at
//! `xMin - lsb`, so left side bearings can change how it rounds.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

fn shifted(shift: i16) -> Arc<FontSet> {
    let mut data = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../bindings/assets/NotoSans-Regular.ttf"),
    )
    .unwrap();
    let n = usize::from(u16::from_be_bytes([data[4], data[5]]));
    let table = |tag: &[u8]| {
        let entry = data[12..12 + n * 16]
            .as_chunks::<16>()
            .0
            .iter()
            .find(|e| &e[..4] == tag)
            .unwrap();
        u32::from_be_bytes(entry[8..12].try_into().unwrap()) as usize
    };
    let (hhea, hmtx) = (table(b"hhea"), table(b"hmtx"));
    let count = usize::from(u16::from_be_bytes([data[hhea + 34], data[hhea + 35]]));
    for glyph in 0..count {
        let at = hmtx + 4 * glyph + 2;
        let bearing = i16::from_be_bytes([data[at], data[at + 1]]) + shift;
        data[at..at + 2].copy_from_slice(&bearing.to_be_bytes());
    }
    Arc::new(FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap())
}

fn letters(font: &Arc<FontSet>, size: u8) -> f32 {
    let text = ('a'..='z')
        .chain('A'..='Z')
        .map(String::from)
        .collect::<Vec<_>>();
    let html = format!("<html><body><p>{}</p></body></html>", text.join(" "));
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 1500.,
            height: 1040.,
            margin: 36.,
            font_size: f32::from(size),
            line_height: 1.3,
            paragraph_spacing: 10.,
        },
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(font.clone()), &config, None)
        .unwrap()
        .glyphs()
        .iter()
        .filter(|g| g.codepoint != 32)
        .map(|g| g.advance)
        .sum()
}

#[test]
fn advances_round_between_the_two_scaled_ends() {
    // The sums of the C engine for the same bytes.
    for (shift, size, total) in [
        (0, 13, 390.),
        (0, 15, 451.),
        (0, 19, 581.),
        (-15, 13, 391.),
        (-15, 15, 452.),
        (-8, 19, 579.),
    ] {
        assert_eq!(letters(&shifted(shift), size), total, "{shift} at {size}");
    }
}
