// SPDX-License-Identifier: MIT
//! Vertical flow: rotated runs keep their horizontal shape, upright glyphs
//! use painted bearings, and decorations follow the block axis. Expected
//! values come from the reference engine.
use exreader_core::error::Format;
use exreader_reflow::text::{GLYPH_SIDEWAYS, GLYPH_VERTICAL, ShapeOptions};
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions};
use std::{path::Path, sync::Arc};

fn font(path: &str) -> Arc<FontSet> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    Arc::new(FontSet::open(root.join(path)).unwrap())
}

fn layout(font: &Arc<FontSet>, body: &str, css: &str) -> Layout {
    let html = format!("<html><body>{body}</body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 200.,
            height: 300.,
            margin: 20.,
            font_size: 16.,
            line_height: 1.25,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!(
            "html{{writing-mode:vertical-lr}}p{{margin:0}}{css}"
        )),
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap()
}

#[test]
fn rotated_runs_keep_ligatures_and_the_line_baseline() {
    let noto = font("bindings/assets/NotoSans-Regular.ttf");
    let page = layout(&noto, "<p>fi office</p>", "p{font-size:22px}");
    let glyphs = page.glyphs();
    assert_eq!(
        (glyphs[0].glyph, glyphs[0].start, glyphs[0].end),
        (1652, 0, 2)
    );
    for g in glyphs {
        assert_eq!(
            g.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS),
            GLYPH_VERTICAL | GLYPH_SIDEWAYS
        );
        assert_eq!(g.x.to_bits(), glyphs[0].x.to_bits());
    }
}

#[test]
fn vertical_offsets_contain_positioning_only() {
    let font = font("tests/fixtures/fonts/vertical-vert.ttf");
    for size in [13.5, 16., 24.] {
        let options = ShapeOptions::new(size);
        for glyph in font.shape_vertical(0, "AVA", &options).unwrap() {
            assert_eq!((glyph.offset_x, glyph.offset_y), (0., 0.));
            assert_eq!(glyph.advance_y.to_bits(), (-size.round()).to_bits());
        }
    }
}

#[test]
fn a_uniform_frame_closes_on_every_page_of_a_column_flow() {
    let fallback = font("tests/fixtures/fonts/fallback.ttf");
    let body = "<p>We. over end, 345 We. jumps 345 office To lazy over the dog q fox \
                quick AVATAR dog dog the We. office</p>";
    let page = layout(&fallback, body, "p{border:1px solid #345}");
    let boxes = page
        .boxes()
        .iter()
        .map(|b| (b.page, b.x, b.y, b.width, b.height, b.border_width, b.flags))
        .collect::<Vec<_>>();
    assert_eq!(
        boxes,
        [
            (0, 20., 20., 160., 260., 1., 0),
            (1, 20., 20., 55., 260., 1., 0)
        ]
    );
}
