// SPDX-License-Identifier: MIT
//! In an oversized outer row, inner row bands remain pagination units.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

fn row(n: usize, other: &str) -> String {
    let text = vec!["X"; n].join("<br/>");
    format!("<tr>{other}<td>{text}</td></tr>")
}

#[test]
fn nested_rows_move_intact_unless_their_band_exceeds_a_page() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let cfg=LayoutConfig{page:LayoutOptions{width:720.,height:1040.,margin:36.,font_size:24.,line_height:1.3,paragraph_spacing:10.},user_css:Some("p{margin:0}table{width:100%;margin:0;padding:0;border-spacing:0}td,th{padding:0;line-height:120px}".into()),..Default::default()};
    let header = "<thead><tr><th>H</th></tr></thead>";
    let adjacent = "<td>Z</td>";
    for (count, head, a, b, expected) in [
        (2, "", "", "", &[1, 8][..]),
        (4, "", "", "", &[5, 6]),
        (10, "", "", "", &[8, 3, 6]),
        (4, "", "<td rowspan='2'>Z</td>", "", &[9, 3]),
        (4, "", adjacent, adjacent, &[6, 7]),
        (4, header, "", "", &[6, 7]),
    ] {
        let inner = format!("<table>{}{}</table>", row(count, a), row(6, b));
        let html = format!(
            "<html><body><p>A</p><table>{head}<tbody><tr><td>{inner}</td></tr></tbody></table></body></html>"
        );
        let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &cfg).unwrap();
        let mut rows = Vec::new();
        while let Some(page) = pager.next(None).unwrap() {
            rows.push(page.lines().len());
        }
        assert_eq!(rows, expected, "{count} {head} {a}");
        assert_eq!(layout.pages().len(), expected.len());
        for (page, &n) in expected.iter().enumerate() {
            assert_eq!(layout.lines().iter().filter(|l| l.page == page).count(), n);
        }
    }
}
