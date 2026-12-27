// SPDX-License-Identifier: MIT
//! Lines keep the scalars of the source. Expected values come from the native
//! library, except for letter spacing.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions};
use std::{path::Path, sync::Arc};

const NOTO: &str = "bindings/assets/NotoSans-Regular.ttf";
const SIMPLE: &str = "tests/fixtures/fonts/fallback.ttf";

fn layout(font: &str, text: &str, css: &str) -> Layout {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let html = format!("<html><body><p>{text}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 300.,
            height: 200.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!("p{{margin:0;text-indent:0}}{css}")),
        ..LayoutConfig::default()
    };
    let font = Arc::new(FontSet::open(root.join(font)).unwrap());
    Layout::create_ex(&doc, Some(font), &config, None).unwrap()
}

fn advances(layout: &Layout) -> Vec<f32> {
    layout.glyphs().iter().map(|g| g.advance).collect()
}

#[test]
fn combining_marks_are_not_composed() {
    let page = layout(NOTO, "e\u{301}x", "");
    let ids: Vec<_> = page.glyphs().iter().map(|g| g.glyph).collect();
    assert_eq!(ids, [72, 2663, 91]);
    for g in &page.glyphs()[..2] {
        assert_eq!((g.start, g.end), (0, 3));
    }
    assert_eq!(page.glyphs()[1].advance, 0.);
    assert!((page.glyphs()[1].offset_x - 0.54).abs() < 0.001);
}

#[test]
fn a_mark_in_a_font_without_layout_tables_keeps_its_place() {
    let page = layout(SIMPLE, "u\u{308}x", "");
    let glyphs = page.glyphs();
    assert_eq!(advances(&page), [18., 18., 18.]);
    assert_eq!((glyphs[1].start, glyphs[1].end), (1, 3));
    assert_eq!((glyphs[1].cluster_start, glyphs[1].cluster_end), (0, 3));
    assert_eq!((glyphs[1].offset_x, glyphs[1].offset_y), (0., 0.));
}

#[test]
fn separators_in_the_text_end_their_lines() {
    let page = layout(NOTO, "a\u{85}b\u{2028}c", "");
    let lines: Vec<_> = page.lines().iter().map(|l| (l.start, l.end)).collect();
    assert_eq!(lines, [(0, 3), (3, 7), (7, 8)]);
}

#[test]
fn letter_spacing_follows_visible_clusters() {
    let css = "*{letter-spacing:2px}";
    let text = "u\u{308}&#xad;x";
    assert_eq!(advances(&layout(SIMPLE, text, css)), [18., 20., 0., 20.]);
}
