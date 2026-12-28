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

#[test]
fn a_cell_whose_padding_does_not_fit_starts_on_the_next_page() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/fonts/primary.ttf");
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 60.,
            height: 154.,
            margin: 0.,
            font_size: 16.,
            line_height: 2.,
            paragraph_spacing: 0.,
        },
        user_css: Some("p{margin:0;text-indent:0}table{border-spacing:0}".into()),
        ..LayoutConfig::default()
    };
    // The first row leaves 26 pixels, less than the padding of the second.
    let html = format!(
        "<table><tr><td>A<br/>A<br/>A<br/>A</td></tr>         <tr><td style='padding:20px'><p>{}</p></td></tr></table>",
        ["A"; 16].join(" ")
    );
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let font = Arc::new(FontSet::open(path).unwrap());
    let layout = Layout::create_ex(&doc, Some(font), &config, None).unwrap();
    let second: Vec<_> = (layout.lines().iter())
        .filter(|line| line.page == 1)
        .map(|line| line.y)
        .collect();
    assert_eq!(second, [20., 52., 84.]);
}
