// SPDX-License-Identifier: MIT
//! Rules are found by the id, class or tag of their subject, and still apply
//! in cascade order.
use exreader_core::document::NodeKind;
use exreader_core::error::Format;
use exreader_core::text::Direction;
use exreader_reflow::StyleSheet;

fn color(css: &str) -> u32 {
    let html = r#"<html><body><div><p class="a b a" id="i">x</p></div></body></html>"#;
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let styles =
        StyleSheet::compute(&doc, 16., 1.4, 0., Direction::Auto, true, Some(css), None).unwrap();
    let paragraph = doc
        .nodes()
        .iter()
        .position(|n| n.kind == NodeKind::Paragraph);
    styles.get(paragraph.unwrap()).color
}

#[test]
fn equal_specificity_keeps_source_order_across_names() {
    for (css, expected) in [
        (".b{color:#010000}.a{color:#020000}", 0x0200_00ff),
        (".a{color:#020000}.b{color:#010000}", 0x0100_00ff),
        ("P{color:#030000}div>*{color:#040000}", 0x0400_00ff),
        ("div>*{color:#040000}P{color:#030000}", 0x0300_00ff),
        ("div p{color:#050000}P{color:#060000}", 0x0500_00ff),
        ("#i{color:#070000}p.a.b{color:#080000}", 0x0700_00ff),
        ("*{color:#090000}", 0x0900_00ff),
        (".c{color:#0a0000}#j{color:#0b0000}", 0x0000_00ff),
    ] {
        assert_eq!(color(css), expected, "{css}");
    }
}
