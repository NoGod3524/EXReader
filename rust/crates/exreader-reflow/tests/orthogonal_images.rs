// SPDX-License-Identifier: MIT
//! A horizontal block in vertical text is as wide as its pictures.
use exreader_core::error::Format;
use exreader_reflow::{BoxKind, FontSet, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

#[test]
fn a_picture_widens_the_horizontal_block_which_holds_it() {
    let font = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../bindings/assets/NotoSans-Regular.ttf");
    let font = Arc::new(FontSet::open(font).unwrap());
    // The missing picture takes a placeholder much wider than the text.
    let html = r#"<html><body><div id="h"><p>a</p><img src="x.png" alt=""/></div></body></html>"#;
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 390.,
            height: 700.,
            margin: 20.,
            font_size: 18.,
            line_height: 1.5,
            paragraph_spacing: 0.,
        },
        user_css: Some("html{writing-mode:vertical-rl}#h{writing-mode:horizontal-tb}".into()),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&Arc::new(doc), Some(font), &config, None).unwrap();
    let image = layout.boxes().iter().find(|b| b.kind == BoxKind::Image);
    let image = image.unwrap();
    assert!((image.x + image.width - 370.).abs() < 0.01, "{image:?}");
}
