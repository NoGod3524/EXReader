// SPDX-License-Identifier: MIT

//! Marks which are graphemes of their own but belong to a letter in front.
//! The glyphs are those of the native library.

use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

fn layout(font: &str, text: &str) -> Layout {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(font);
    let font = Arc::new(FontSet::open(path).unwrap());
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 300.,
            height: 200.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        ..LayoutConfig::default()
    };
    let html = format!("<html><body><p>{text}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    Layout::create_ex(&doc, Some(font), &config, None).unwrap()
}

#[test]
fn a_burmese_vowel_sign_is_shaped_with_its_letter() {
    // A dotted circle would appear in front of a separate sign.
    for (text, expected) in [
        ("စာ", &[(0, 9, 13.), (0, 368, 9.)][..]),
        (
            "ကျေး",
            &[(0, 372, 12.), (0, 4, 22.), (0, 382, 5.), (0, 379, 6.)],
        ),
    ] {
        let page = layout("wp7/fonts/mymr-real.ttf", text);
        let glyphs = page.glyphs().iter();
        let found: Vec<_> = glyphs.map(|g| (g.start, g.glyph, g.advance)).collect();
        assert_eq!(found, expected, "{text}");
    }
}

#[test]
fn a_mark_behind_a_control_attaches_to_the_letter() {
    for (text, start) in [("ب\u{ad}\u{64e}", 4), ("ب\u{200f}\u{64e}", 5)] {
        let page = layout("shaping/shaping.ttf", text);
        let mark = page.glyphs().iter().find(|g| g.start == start).unwrap();
        assert_eq!((mark.glyph, mark.offset_x, mark.offset_y), (33, -6., 12.));
    }
}
