// SPDX-License-Identifier: MIT
//! Auto table layout must measure the same first-line indent it places.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

#[test]
fn column_bounds_include_the_first_indent_once() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let measure = |text: &str, indent: &str| {
        let fill = "ABCDEFG ".repeat(18);
        let html = format!(
            "<html><body><table><tbody><tr><td><p>{text}</p></td><td><p>{fill}</p></td></tr></tbody></table></body></html>"
        );
        let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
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
                "table{{width:100%;border-spacing:0}}td{{padding:0}}p{{margin:0;{indent}}}"
            )),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let mut pager = Pager::create(doc, Some(font.clone()), &cfg).unwrap();
        let page = pager.next(None).unwrap().unwrap();
        assert_eq!(layout.lines(), page.lines());
        let idx = layout
            .lines()
            .iter()
            .position(|line| line.start >= text.len())
            .unwrap();
        (idx, layout.lines()[idx].x)
    };
    for (text, style, rows, x) in [
        ("ABCDEFG", "", 1, 142.0),
        ("ABCDEFG", "text-indent:48px", 1, 238.0),
        ("A B C D E F G", "", 4, 86.039),
        ("A B C D E F G", "text-indent:48px", 3, 173.951),
    ] {
        let (count, actual) = measure(text, style);
        assert_eq!(count, rows);
        assert!((actual - x).abs() < 0.002, "{text} {style} {actual}");
    }
    let cjk = "\u{754c}".repeat(7);
    let (_, auto) = measure(&cjk, "");
    let (_, reset) = measure(&cjk, "text-indent:0");
    // The second paragraph remains Latin, with no automatic indent.
    assert!(auto > reset);
}

#[test]
fn a_space_before_a_float_does_not_use_up_its_indent() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let second_column = |before: &str| {
        let fill = "ABCDEFG ".repeat(40);
        let html = format!(
            "<html><body><table><tbody><tr><td><p>{before}<span>WWWWWWWWWW</span></p></td><td><p>{fill}</p></td></tr></tbody></table></body></html>"
        );
        let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
        let cfg = LayoutConfig {
            page: LayoutOptions {
                width: 720.,
                height: 1040.,
                margin: 36.,
                font_size: 24.,
                line_height: 1.3,
                paragraph_spacing: 10.,
            },
            user_css: Some(
                "table{width:100%;border-spacing:0}td{padding:0}p{margin:0;text-indent:48px}span{float:left}"
                    .into(),
            ),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let start = before.len() + 10;
        let line = layout.lines().iter().find(|line| line.start >= start);
        line.unwrap().x
    };
    // The preferred widths differ by the letter, the minimum widths do not.
    assert!((second_column("i ") - second_column("")).abs() < 1.);
}
