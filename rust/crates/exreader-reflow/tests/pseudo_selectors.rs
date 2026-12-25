// SPDX-License-Identifier: MIT
//! Unsupported selectors must not accidentally target real document text.
use exreader_core::error::Format;
use exreader_reflow::{Layout, LayoutConfig};

#[test]
fn pseudo_rules_do_not_hide_their_originating_element() {
    let doc = exreader_formats::open_memory(
        Format::Html,
        br#"<html><body><div><h1 class="heading">ABC</h1><p>XYZ</p><h3>P</h3></div></body></html>"#,
    )
    .unwrap();
    for (selector, count) in [
        ("h1::after", 7),
        ("h1:before", 7),
        ("h1:first-child", 7),
        ("h1:nth-child(1)", 7),
        ("h1::marker", 7),
        ("div:hover h1", 7),
        ("h1.heading::after,h3", 6),
        ("div h1.heading", 4),
    ] {
        let config = LayoutConfig {
            user_css: Some(format!("{selector}{{display:none}}")),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, None, &config, None).unwrap();
        assert_eq!(
            layout
                .glyphs()
                .iter()
                .filter(|g| matches!(g.codepoint, 65..=90))
                .count(),
            count,
            "{selector}"
        );
    }
}
