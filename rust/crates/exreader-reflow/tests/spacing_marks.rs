// SPDX-License-Identifier: MIT

//! Spacing vowel signs of Burmese are graphemes of their own. Layout must
//! shape them with their letter, or a dotted circle appears in each word.

use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

#[test]
fn a_burmese_vowel_sign_is_shaped_with_its_letter() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/wp7/fonts/mymr-real.ttf");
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
    // Glyphs and advances of the native library.
    for (text, expected) in [
        ("စာ", &[(0, 9, 13.), (0, 368, 9.)][..]),
        (
            "ကျေး",
            &[(0, 372, 12.), (0, 4, 22.), (0, 382, 5.), (0, 379, 6.)],
        ),
    ] {
        let html = format!("<html><body><p>{text}</p></body></html>");
        let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
        let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
        let glyphs = layout.glyphs().iter();
        let found: Vec<_> = glyphs.map(|g| (g.start, g.glyph, g.advance)).collect();
        assert_eq!(found, expected, "{text}");
    }
}
