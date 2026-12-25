// SPDX-License-Identifier: MIT
//! Normal flow checks the resolved content measure, including vertical columns.
use exreader_core::error::{Format, Status};
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

#[test]
fn one_pixel_of_content_is_required_before_wrapping() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let doc = Arc::new(
        exreader_formats::open_memory(
            Format::Html,
            b"<html><body><div><p>AA</p></div></body></html>",
        )
        .unwrap(),
    );
    for (size, rule, ok) in [
        (24., "div{width:0}", false),
        (24., "div{width:0.99px}", false),
        (24., "div{width:1px}", true),
        (24., "div{max-width:0.99px}", false),
        (24., "div{margin:0 9em}", true),
        (36., "div{margin:0 9em}", false),
        (24., "div{padding:0 9em}", true),
        (36., "div{padding:0 9em}", false),
        (24., "div{margin:0 323.5px}", true),
        (24., "div{margin:0 323.51px}", false),
        (
            24.,
            "html{writing-mode:vertical-rl}div{height:0.99px}",
            false,
        ),
        (24., "html{writing-mode:vertical-rl}div{height:1px}", true),
        (24., "div{width:10px}p{padding:0 4.5px}", true),
        (24., "div{width:10px}p{padding:0 4.6px}", false),
        (24., "div{width:0;display:none}", true),
    ] {
        let config = LayoutConfig {
            page: LayoutOptions {
                width: 720.,
                height: 1040.,
                margin: 36.,
                font_size: size,
                line_height: 1.3,
                paragraph_spacing: 10.,
            },
            user_css: Some(rule.into()),
            ..LayoutConfig::default()
        };
        let whole = Layout::create_ex(&doc, Some(font.clone()), &config, None);
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &config).unwrap();
        let page = pager.next(None);
        let expected = if ok { None } else { Some(Status::Argument) };
        assert_eq!(
            whole.err().map(|e| e.status),
            expected,
            "whole {size} {rule}"
        );
        assert_eq!(
            page.err().map(|e| e.status),
            expected,
            "pager {size} {rule}"
        );
    }
}
