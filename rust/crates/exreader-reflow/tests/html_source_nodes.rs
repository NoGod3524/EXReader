// SPDX-License-Identifier: MIT
//! Node references in standalone HTML layouts use the projected UTF-8 text.
use exreader_core::document::NodeKind;
use exreader_reflow::{BlockKind, FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{path::Path, sync::Arc};

#[test]
fn standalone_html_blocks_and_glyphs_reference_their_source_nodes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    let font = Arc::new(FontSet::open(root.join("fonts/primary.ttf")).unwrap());
    let config = LayoutConfig {
        document_css: false,
        ..LayoutConfig::default()
    };
    // The native reader measures decoded UTF-8 bytes and inserts a newline
    // between blocks. The HTML tree retains extra elements around that text.
    for (file, expected) in [
        ("sample.html", &[(0, 14), (15, 42), (43, 60)][..]),
        (
            "complex-text.html",
            &[
                (0, 42),
                (43, 79),
                (80, 153),
                (154, 188),
                (189, 246),
                (247, 306),
            ],
        ),
    ] {
        let doc = exreader_formats::open(root.join(file)).unwrap();
        let layout = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
        let blocks: Vec<_> = layout.blocks().iter().map(|b| (b.start, b.end)).collect();
        assert_eq!(blocks, expected, "{file}");
        for block in layout.blocks() {
            let node = &doc.nodes()[block.node];
            let kind = if block.kind == BlockKind::Title {
                NodeKind::Heading
            } else {
                NodeKind::Text
            };
            assert_eq!(node.kind, kind);
            assert_eq!(node.start.zip(node.end), Some((block.start, block.end)));
        }
        let mut nodes = Vec::new();
        for g in layout.glyphs() {
            let node = &doc.nodes()[g.node];
            assert_eq!(node.kind, NodeKind::Text);
            let (start, end) = node.start.zip(node.end).unwrap();
            assert!(start <= g.start && g.start < g.end && g.end <= end);
            if nodes.last() != Some(&(start, end)) {
                nodes.push((start, end));
            }
        }
        assert_eq!(nodes, expected, "{file}");
        for offset in (0..=doc.text().len()).filter(|&i| doc.text().is_char_boundary(i)) {
            let point = doc.cfi_point_at(0, offset, None).unwrap();
            let path = doc.cfi_path_create(0, point, None).unwrap();
            let resolved = doc.cfi_path_resolve(0, &path, None).unwrap();
            assert_eq!(doc.cfi_point_offset(0, resolved, None).unwrap(), offset);
        }
    }
}

#[test]
fn inline_content_keeps_the_source_range_of_its_paragraph() {
    let html = "<p>甲 <em id='quote'>乙</em><script>ignore()</script> 丙</p><p>丁</p>";
    let doc = Arc::new(exreader_formats::parse_html(html.as_bytes()).unwrap());
    assert_eq!(doc.text(), "甲 乙 丙\n丁");
    let config = LayoutConfig {
        user_css: Some("html > body > p {font-size:18px} em {font-size:27px}".to_owned()),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&doc, None, &config, None).unwrap();
    assert_eq!(doc.locate("quote").unwrap().offset, Some(4));
    let quoted = layout.glyphs().iter().find(|g| g.start == 4).unwrap();
    assert_eq!(quoted.size, 27.);
    assert_eq!(layout.glyphs()[0].size, 18.);
    let point = doc.cfi_point_at(0, quoted.start, None).unwrap();
    assert_eq!(point.node, quoted.node);
    let path = doc.cfi_path_create(0, point, None).unwrap();
    assert_eq!(doc.cfi_path_resolve(0, &path, None).unwrap(), point);
    let block = layout.blocks()[0];
    let node = &doc.nodes()[block.node];
    assert_eq!((block.start, block.end), (0, 11));
    assert_eq!(node.start.zip(node.end), Some((block.start, block.end)));
    assert_eq!(node.kind, NodeKind::Paragraph);
    let mut pager = Pager::create(doc, None, &config).unwrap();
    let page = pager.next(None).unwrap().unwrap();
    assert_eq!(page.blocks(), layout.blocks());
    assert_eq!(page.glyphs(), layout.glyphs());
}

#[test]
fn nested_rtl_text_and_notes_use_the_nearest_covering_element() {
    let html = "<p dir='rtl'><span id='group'>אב <em>גד</em><br>הו <em>זח</em></span></p>\
                <aside role='doc-footnote'>甲<span>乙</span></aside>";
    let doc = exreader_formats::parse_html(html.as_bytes()).unwrap();
    let layout = Layout::create(&doc, None, None).unwrap();
    let lines: Vec<_> = layout.lines().iter().map(|l| (l.start, l.end)).collect();
    assert_eq!(lines, [(0, 9), (10, 19), (20, 26)]);
    let [before, after, note] = layout.blocks() else {
        panic!("unexpected blocks: {:?}", layout.blocks());
    };
    assert_eq!(doc.nodes()[before.node].attribute("id"), Some("group"));
    assert_eq!(after.node, before.node);
    assert_eq!((before.start, before.end, before.line_count), (0, 9, 1));
    assert_eq!((after.start, after.end, after.line_count), (10, 19, 1));
    assert_eq!(doc.nodes()[note.node].kind, NodeKind::Note);
    assert_eq!((note.start, note.end), (20, 26));
}

#[test]
fn soft_wraps_with_a_shared_owner_stay_in_one_block() {
    let doc = exreader_formats::parse_html(b"<p>A<em>B</em> C<em>D</em></p>").unwrap();
    let options = LayoutOptions {
        width: 35.,
        margin: 0.,
        font_size: 20.,
        ..LayoutOptions::default()
    };
    let layout = Layout::create(&doc, None, Some(options)).unwrap();
    assert_eq!(layout.lines().len(), 2);
    let [block] = layout.blocks() else {
        panic!("unexpected blocks: {:?}", layout.blocks());
    };
    assert_eq!(doc.nodes()[block.node].kind, NodeKind::Paragraph);
    assert_eq!((block.start, block.end, block.line_count), (0, 5, 2));
}
