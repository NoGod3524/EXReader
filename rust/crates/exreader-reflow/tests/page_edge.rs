// SPDX-License-Identifier: MIT
//! The last line is kept at an exact fit, but not at a subpixel overflow.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

#[test]
fn exact_fit_and_fractional_overflow_are_distinct() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let lines = ["A"; 32].join("<br/>");
    let html = format!("<html><body><p>{lines}</p></body></html>");
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
    for (start, expected) in [
        ("6.999", 31),
        ("7", 31),
        ("7.001", 30),
        ("7.005", 30),
        ("7.02", 30),
    ] {
        let cfg = LayoutConfig {
            page: LayoutOptions {
                width: 720.,
                height: 1040.,
                margin: 36.,
                font_size: 24.,
                line_height: 1.3,
                paragraph_spacing: 10.,
            },
            user_css: Some(format!(
                "p{{margin:{start}px 0 0 0;font-size:20px;line-height:31px}}"
            )),
            ..LayoutConfig::default()
        };
        let whole = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &cfg).unwrap();
        assert_eq!(
            pager.next(None).unwrap().unwrap().lines().len(),
            expected,
            "{start}"
        );
        assert_eq!(
            pager.next(None).unwrap().unwrap().lines().len(),
            32 - expected
        );
        assert_eq!(whole.pages().len(), 2);
        assert_eq!(
            whole.lines().iter().filter(|l| l.page == 0).count(),
            expected
        );
    }
}
