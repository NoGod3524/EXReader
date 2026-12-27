// SPDX-License-Identifier: MIT
//! Standalone HTML whitespace and its projected UTF-8 / raw UTF-16 boundaries.
use exreader_core::document::NodeKind;
use exreader_formats::parse_html;

#[test]
fn ascii_separators_are_kept_across_inline_nodes() {
    let html = "<p> \t甲  <em id='quote'>“A”</em>\n𠀀\r </p><p>乙<span>  </span>丁</p>";
    let mut doc = parse_html(html.as_bytes()).unwrap();
    let expected = "甲 “A” 𠀀\n乙 丁";
    assert_eq!(doc.text(), expected);

    let nodes: Vec<_> = doc
        .nodes()
        .iter()
        .filter(|n| n.kind == NodeKind::Text)
        .collect();
    assert_eq!(nodes[0].text.as_deref(), Some(" \t甲  "));
    assert_eq!(nodes[1].text.as_deref(), Some("“A”"));
    assert_eq!(nodes[2].text.as_deref(), Some("\n𠀀\n "));
    // The next nonempty text node owns a collapsed inter-node separator.
    assert_eq!(nodes[0].start.zip(nodes[0].end), Some((0, 3)));
    assert_eq!(nodes[1].start.zip(nodes[1].end), Some((3, 11)));
    assert_eq!(nodes[2].start.zip(nodes[2].end), Some((11, 16)));
    assert_eq!(doc.locate("quote").unwrap().offset, Some(4));

    doc.finish_projection().unwrap();
    assert_eq!(doc.text(), expected);
    for offset in (0..=expected.len()).filter(|&i| expected.is_char_boundary(i)) {
        let point = doc.cfi_point_at(0, offset, None).unwrap();
        let path = doc.cfi_path_create(0, point, None).unwrap();
        let resolved = doc.cfi_path_resolve(0, &path, None).unwrap();
        assert_eq!(doc.cfi_point_offset(0, resolved, None).unwrap(), offset);
    }
    // The raw newline takes one UTF-16 unit and the supplementary Han takes two.
    assert_eq!(doc.cfi_point_at(0, 16, None).unwrap().offset, Some(3));
}

#[test]
fn only_ascii_whitespace_is_folded() {
    // The projection of the native library. Its named entity is a space.
    let html = "<p>甲\u{3000}乙\u{a0}丙</p><p>甲 <em>\u{3000}</em>乙</p><p>甲\u{a0}\t乙</p>\
                <p>a&nbsp;b&#160;c</p>";
    let mut doc = parse_html(html.as_bytes()).unwrap();
    let expected = "甲\u{3000}乙\u{a0}丙\n甲 \u{3000}乙\n甲\u{a0} 乙\na b\u{a0}c";
    assert_eq!(doc.text(), expected);
    doc.finish_projection().unwrap();
    for offset in (0..=expected.len()).filter(|&i| expected.is_char_boundary(i)) {
        let point = doc.cfi_point_at(0, offset, None).unwrap();
        assert_eq!(doc.cfi_point_offset(0, point, None).unwrap(), offset);
    }
}

#[test]
fn xhtml_files_share_the_html_projection() {
    let xhtml = r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml">
        <body><p>甲 <em>“A”</em> 乙</p></body></html>"#;
    let doc = parse_html(xhtml.as_bytes()).unwrap();
    assert_eq!(doc.resources()[0].media_type, "application/xhtml+xml");
    assert_eq!(doc.text(), "甲 “A” 乙");
}
