// SPDX-License-Identifier: MIT
//! A line which starts within a joined word is fitted with the forms it shows.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

#[test]
fn a_narrower_form_behind_a_break_stays_on_the_line() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/shaping/shaping.ttf");
    let font = Arc::new(FontSet::open(path).unwrap());
    let html = "<html><body><p>\u{628}\u{644}\u{627}\u{628}</p></body></html>";
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 100.,
            height: 900.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.4,
            paragraph_spacing: 0.,
        },
        // Behind the first letter the joined ligature needs 15 pixels and the
        // isolated one 14, so that only the latter shares a line with the rest.
        user_css: Some("p{margin:0;width:26px}".into()),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&doc, Some(font), &config, None).unwrap();
    let widths: Vec<f32> = layout.lines().iter().map(|line| line.width).collect();
    assert_eq!(widths, [12., 26.]);
}
