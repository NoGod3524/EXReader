// SPDX-License-Identifier: MIT

//! Paragraphs which a float interrupts. The lines are those of the native
//! library for the same markup.

use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

const SHAPING: &str = "tests/fixtures/shaping/shaping.ttf";
const CURSIVE: &str = "tests/fixtures/shaping/line-boundary.ttf";
const LATIN: &str = "bindings/assets/NotoSans-Regular.ttf";

fn layout(font: &str, width: f32, css: &str, body: &str) -> Layout {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let font = Arc::new(FontSet::open(root.join(font)).unwrap());
    let html = format!("<html><body>{body}</body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let doc = Arc::new(doc);
    let config = LayoutConfig {
        page: LayoutOptions {
            width,
            height: 200.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(css.to_owned()),
        ..LayoutConfig::default()
    };
    let all = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
    let mut pager = Pager::create(doc, Some(font), &config).unwrap();
    assert_eq!(pager.next(None).unwrap().unwrap().lines(), all.lines());
    all
}

fn check(layout: &Layout, expected: &[(usize, usize, f32, f32)]) {
    let lines = layout.lines();
    assert_eq!(lines.len(), expected.len(), "{lines:?}");
    for (line, &(start, end, x, y)) in lines.iter().zip(expected) {
        assert_eq!((line.start, line.end), (start, end), "{lines:?}");
        assert!((line.x - x).abs() < 0.01, "{lines:?}");
        assert!((line.y - y).abs() < 0.01, "{lines:?}");
    }
}

#[test]
fn the_whole_paragraph_decides_on_its_direction() {
    // The last line starts with a Hebrew letter in a left-to-right paragraph.
    let body = "<p>abc אב <span>xxxxx</span>ג</p>";
    let page = layout(SHAPING, 60., "span{float:right}", body);
    check(
        &page,
        &[(0, 8, 0., 0.), (8, 14, 5., 24.), (14, 16, 0., 48.)],
    );
    // A bracket alone in front of the float belongs to the Hebrew text.
    let body = "<p>)<span>xxxxxx</span>א</p>";
    let page = layout(SHAPING, 60., "span{float:left}", body);
    check(&page, &[(0, 1, 50., 0.), (1, 7, 0., 24.), (7, 9, 50., 48.)]);
}

#[test]
fn a_letter_beside_a_float_needs_room_for_its_final_form() {
    // The initial form fits into the gap, and the isolated one does not.
    let body = "<div style='float:left;width:48.5px'>x</div>بب";
    let page = layout(CURSIVE, 60., "", body);
    check(&page, &[(0, 1, 0., 0.), (2, 6, 37.4, 24.)]);
}

#[test]
fn a_break_in_front_of_all_text_keeps_the_indent_of_a_float() {
    let css = "p{text-indent:20px}b{float:right}";
    let page = layout(SHAPING, 200., css, "<p><b><br>aa bb</b></p>");
    check(&page, &[(0, 5, 150.86, 0.)]);
}

#[test]
fn block_properties_of_an_inline_element_keep_its_letters_joined() {
    for style in ["", "text-indent:3px", "text-align:right", "hyphens:none"] {
        let body = format!("<p>A<span style='{style}'>V</span></p>");
        let page = layout(LATIN, 200., "", &body);
        let advance = page.glyphs()[0].advance;
        assert!((advance - 12.2).abs() < 0.001, "{style} {advance}");
    }
}
