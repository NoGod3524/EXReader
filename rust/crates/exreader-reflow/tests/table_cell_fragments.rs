// SPDX-License-Identifier: MIT
//! A tall table row advances each column separately under a repeating header.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

#[test]
fn staggered_cell_lines_fill_the_page_without_repeating_body_text() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 720.,
            height: 1040.,
            margin: 36.,
            font_size: 24.,
            line_height: 1.3,
            paragraph_spacing: 10.,
        },
        user_css: Some(
            "table{width:100%;border-spacing:0}td,th{padding:0;line-height:120px}".into(),
        ),
        ..LayoutConfig::default()
    };
    for (left, right, counts) in [
        (11, 10, &[15, 10][..]),
        (12, 9, &[14, 11]),
        (18, 13, &[13, 16, 8]),
        (18, 15, &[14, 16, 9]),
        (4, 3, &[9]),
        (10, 10, &[16, 8]),
    ] {
        let a = vec!["X"; left].join("<br/>");
        let b = vec!["Y"; right].join("<br/>");
        let html = format!(
            concat!(
                "<html><body><table><thead><tr><th>A</th><th>B</th></tr></thead>",
                "<tbody><tr><td>{}</td><td>{}</td></tr></tbody></table></body></html>"
            ),
            a, b
        );
        let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
        let layout = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
        assert_eq!(layout.pages().len(), counts.len());
        let mut pager = Pager::create(doc, Some(font.clone()), &config).unwrap();
        let mut body = std::collections::BTreeSet::new();
        for (idx, &n) in counts.iter().enumerate() {
            let page = pager.next(None).unwrap().unwrap();
            assert_eq!(page.lines().len(), n, "{left} {right} {idx}");
            assert_eq!(
                layout
                    .lines()
                    .iter()
                    .filter(|line| line.page == idx)
                    .count(),
                n
            );
            for line in &page.lines()[2..] {
                assert!(line.y >= 36. && line.y + line.height <= 1004.);
                assert!(body.insert(line.start));
            }
        }
        assert_eq!(body.len(), left + right);
        assert!(pager.next(None).unwrap().is_none());
    }
}
