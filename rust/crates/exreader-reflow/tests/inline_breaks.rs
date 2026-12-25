// SPDX-License-Identifier: MIT
//! Forced inline markup flushes content without synthesizing empty lines.
use exreader_core::error::Format;
use exreader_reflow::{Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

#[test]
fn only_pending_content_advances_at_a_markup_break() {
    for (content, positions) in [
        ("ABC<br/>DEF", &[36., 60., 94.][..]),
        ("ABC<br/><br/>DEF", &[36., 60., 94.][..]),
        ("ABC<br/>\n<br/>DEF", &[36., 60., 94.][..]),
        ("<br/>ABC", &[36., 70.][..]),
        ("ABC<br/>", &[36., 70.][..]),
        ("<br/><br/>", &[46.][..]),
    ] {
        let markup = format!("<html><body><div><p>{content}</p><p>XYZ</p></div></body></html>");
        let doc = Arc::new(exreader_formats::open_memory(Format::Html, markup.as_bytes()).unwrap());
        let cfg = LayoutConfig {
            page: LayoutOptions {
                width: 720.,
                height: 1040.,
                margin: 36.,
                font_size: 20.,
                line_height: 1.2,
                paragraph_spacing: 10.,
            },
            ..LayoutConfig::default()
        };
        let all = Layout::create_ex(&doc, None, &cfg, None).unwrap();
        let mut pager = Pager::create(doc.clone(), None, &cfg).unwrap();
        assert_eq!(all.lines().len(), positions.len(), "{content}");
        for (line, expected) in all.lines().iter().zip(positions) {
            assert!((line.y - expected).abs() < 0.001, "{content} {}", line.y);
        }
        let page = pager.next(None).unwrap().unwrap();
        assert_eq!(page.lines(), all.lines());
        assert!(pager.next(None).unwrap().is_none());
    }
}
