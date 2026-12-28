// SPDX-License-Identifier: MIT

//! Horizontal text in one cell of a column. The font has digits of 600 units
//! and a period of 300, and the expected cells are those of the native library.

use exreader_core::error::Format;
use exreader_reflow::{FontSet, GLYPH_COMBINED, GLYPH_UNDERLINE, Layout};
use exreader_reflow::{LayoutConfig, LayoutOptions};
use std::sync::Arc;

fn layout(body: &str) -> Layout {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/fonts/combine.ttf");
    let font = Arc::new(FontSet::open(path).unwrap());
    let css = "html,body,p{writing-mode:vertical-rl;margin:0;text-indent:0}\
               i{font-style:normal;text-combine-upright:all}";
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 200.,
            height: 120.,
            margin: 8.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(css.into()),
        ..LayoutConfig::default()
    };
    let html = format!("<html><body><p>{body}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    Layout::create_ex(&doc, Some(font), &config, None).unwrap()
}

/// Size, advance, offsets and boundary flags of the combined glyphs.
fn cells(layout: &Layout) -> Vec<([f32; 4], u32)> {
    let glyphs = layout.glyphs().iter();
    glyphs
        .filter(|g| g.flags & GLYPH_COMBINED != 0)
        .map(|g| ([g.size, g.advance, g.offset_x, g.offset_y], g.boundaries))
        .collect()
}

#[test]
fn a_cell_is_centered_by_its_ink_and_breaks_like_its_text() {
    for (body, expected) in [
        (
            "甲<i>12</i>甲",
            &[
                ([16.667, 0., -10., -15.833], 3),
                ([16.667, 20., 0., -15.833], 0),
            ][..],
        ),
        (
            "<i>1.</i>",
            &[([20., 0., -9., -17.], 1), ([20., 20., 3., -17.], 0)],
        ),
        // The edge of a line does not shape a cell again.
        ("甲甲甲甲<i>1</i>2", &[([20., 20., -6., -17.], 3)]),
        // Each text has a cell of its own.
        (
            "甲<i>1<span>2</span></i>甲",
            &[([20., 20., -6., -17.], 3), ([20., 20., -6., -17.], 1)],
        ),
        ("甲<i>1 2</i>甲", &[]),
        ("甲<i>12345</i>甲", &[]),
    ] {
        let found = cells(&layout(body));
        assert_eq!(found.len(), expected.len(), "{body}");
        for ((found, flags), (values, boundaries)) in found.iter().zip(expected) {
            assert_eq!(flags, boundaries, "{body}");
            for (a, b) in found.iter().zip(values) {
                assert!((a - b).abs() < 0.02, "{body}: {found:?} {values:?}");
            }
        }
    }
}

#[test]
fn a_cell_keeps_the_decoration_and_node_of_its_text() {
    let page = layout("甲<u><i>12</i></u>甲");
    let g = page.glyphs();
    assert!(g[1..3].iter().all(|g| g.flags & GLYPH_UNDERLINE != 0));
    assert_eq!(
        [g[0].flags & GLYPH_UNDERLINE, g[3].flags & GLYPH_UNDERLINE],
        [0; 2]
    );
    // The cell belongs to a text inside of both elements.
    assert_eq!((g[1].node, g[2].node), (g[0].node + 3, g[0].node + 3));
}

#[test]
fn letters_kern_across_elements_when_a_float_is_measured() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../bindings/assets/NotoSans-Regular.ttf");
    let font = Arc::new(FontSet::open(path).unwrap());
    let width = |body: &str| {
        let html = format!("<html><body>{body}<p>x</p></body></html>");
        let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
        let config = LayoutConfig::default();
        let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
        layout.lines()[0].width
    };
    let float = |text: &str| width(&format!("<div style='float:left'>{text}</div>"));
    assert_eq!(float("A<span>V</span>A"), float("AVA"));
}

#[test]
fn a_column_keeps_a_cell_with_the_text_it_cannot_leave() {
    let body = "<table><tr><td>1.<i>2</i></td><td>甲甲甲甲甲甲甲甲甲甲甲甲</td></tr></table>";
    let page = layout(body);
    let line = page.lines()[0];
    assert_eq!((line.start, line.end, line.height), (0, 3, 38.));
}
