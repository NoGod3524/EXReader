// SPDX-License-Identifier: MIT
//! Rotated text of a column keeps its direction. The expected glyphs are
//! those of the native library.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, GLYPH_SIDEWAYS, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

#[test]
fn letters_join_from_right_to_left_in_a_column() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/shaping/shaping.ttf");
    let input = FontInput::from_vec(std::fs::read(path).unwrap(), 0);
    let html = "<html><body><p>ببA</p></body></html>";
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 180.,
            height: 800.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some("html{writing-mode:vertical-rl}".to_owned()),
        ..LayoutConfig::default()
    };
    let fonts = Arc::new(FontSet::create(&[input]).unwrap());
    let layout = Layout::create_ex(&doc, Some(fonts), &config, None).unwrap();
    let glyphs = layout.glyphs();
    assert!(glyphs.iter().all(|g| g.flags & GLYPH_SIDEWAYS != 0));
    // The initial form comes last in visual order.
    let found: Vec<_> = glyphs.iter().map(|g| (g.start, g.glyph)).collect();
    assert_eq!(found, [(4, 2), (2, 22), (0, 20)]);
}
