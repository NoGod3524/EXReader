// SPDX-License-Identifier: MIT
//! A float's percentage maximum refers to the containing block once.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

#[test]
fn float_width_is_assigned_before_laying_out_descendants() {
    let doc = Arc::new(
        exreader_formats::open_memory(
            Format::Html,
            b"<html><body><div><p>A</p></div><p>B</p></body></html>",
        )
        .unwrap(),
    );
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    for (width, maximum, child, center) in [
        ("100%", "50%", "auto", 198.),
        ("100%", "75%", "auto", 279.),
        ("100%", "50%", "50%", 117.),
        ("100%", "324px", "auto", 198.),
        ("50%", "100%", "50%", 117.),
    ] {
        let css = format!(
            "div{{float:left;width:{width};max-width:{maximum}}}div p{{width:{child};text-align:center}}p{{margin:0}}"
        );
        let cfg = LayoutConfig {
            page: LayoutOptions {
                width: 720.,
                height: 1040.,
                margin: 36.,
                font_size: 24.,
                line_height: 1.3,
                paragraph_spacing: 10.,
            },
            user_css: Some(css),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &cfg).unwrap();
        let page = pager.next(None).unwrap().unwrap();
        assert_eq!(layout.lines().len(), 2);
        for flow in [page.lines(), layout.lines()] {
            let line = &flow[0];
            assert!(
                (line.x + 0.5 * line.width - center).abs() < 0.01,
                "{width} {maximum} {child}"
            );
        }
    }
}

#[test]
fn intact_floats_move_to_a_fresh_page_but_tall_floats_split() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let cfg = LayoutConfig {
        page: LayoutOptions {
            width: 720.,
            height: 1040.,
            margin: 36.,
            font_size: 24.,
            line_height: 1.3,
            paragraph_spacing: 10.,
        },
        user_css: Some("p,div{margin:0;line-height:120px}div{float:left;width:50%}".into()),
        ..LayoutConfig::default()
    };
    for (count, expected) in [(1, &[8][..]), (2, &[9]), (3, &[6, 4]), (10, &[9, 8])] {
        let before = ["P"; 6].join("<br/>");
        let float = vec!["F"; count].join("<br/>");
        let html = format!("<html><body><p>{before}</p><div>{float}</div><p>B</p></body></html>");
        let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &cfg).unwrap();
        let whole = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let mut rows = Vec::new();
        while let Some(page) = pager.next(None).unwrap() {
            rows.push(page.lines().len());
        }
        assert_eq!(rows, expected);
        assert_eq!(whole.pages().len(), expected.len());
        let y = if count == 3 { 36. } else { 756. };
        assert!((whole.lines()[6].y - y).abs() < 0.01);
    }
}
