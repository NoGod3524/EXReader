// SPDX-License-Identifier: MIT
//! Projected text continuity and chapter structure across pagination modes.
use exreader_core::error::{Format, Status};
use exreader_reflow::{Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

fn config() -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width: 180.,
            height: 116.,
            margin: 8.,
            font_size: 14.,
            line_height: 1.4,
            paragraph_spacing: 4.,
        },
        ..Default::default()
    }
}

#[test]
fn separators_and_decorations_do_not_break_page_ranges() {
    let body = "<p>One two three four five six seven eight.</p>".repeat(18);
    let html = format!("<html><body><div>{body}</div></body></html>");
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
    let cfg = LayoutConfig {
        user_css: Some("p,div{background:#ff0000}".to_owned()),
        ..config()
    };
    let whole = Layout::create_ex(&doc, None, &cfg, None).unwrap();
    assert!(whole.pages().len() > 2);
    let mut pager = Pager::create(doc.clone(), None, &cfg).unwrap();
    let mut offset = 0;
    for expected in whole.pages() {
        let page = pager.next(None).unwrap().unwrap();
        let range = page.pages()[0];
        // The paragraph separator between two pages belongs to neither.
        if offset > 0 {
            assert!(doc.text()[offset..].starts_with(char::from(10)));
            offset += 1;
        }
        assert_eq!(range.start, offset);
        assert!(range.end > offset);
        assert_eq!((range.start, range.end), (expected.start, expected.end));
        assert!(
            page.boxes()
                .iter()
                .all(|b| b.start >= offset && b.end <= range.end)
        );
        offset = range.end;
    }
    assert_eq!(offset, doc.text().len());
    assert!(pager.next(None).unwrap().is_none());
}

#[test]
fn reflow_page_dimensions_match_the_sdk_endpoints() {
    use exreader_reflow::validate_config;
    let mut cfg = config();
    cfg.page.margin = 0.;
    for (width, height, valid) in [
        (32., 32., true),
        (31.99, 32., false),
        (32., 31.99, false),
        (16_384., 16_384., true),
        (16_385., 16_384., false),
        (16_384., 16_385., false),
    ] {
        cfg.page.width = width;
        cfg.page.height = height;
        if valid {
            validate_config(&cfg).unwrap();
        } else {
            assert_eq!(validate_config(&cfg).unwrap_err().status, Status::Argument);
        }
    }
}

#[test]
fn oversized_css_line_cannot_be_placed_on_empty_page() {
    let doc = Arc::new(
        exreader_formats::open_memory(
            Format::Html,
            b"<html><body><p style='line-height:280px'>A</p></body></html>",
        )
        .unwrap(),
    );
    assert_eq!(
        Layout::create_ex(&doc, None, &config(), None)
            .unwrap_err()
            .status,
        Status::Limit
    );
    let mut pager = Pager::create(doc, None, &config()).unwrap();
    for _ in 0..2 {
        assert_eq!(pager.next(None).unwrap_err().status, Status::Limit);
    }
}

#[test]
fn linked_chapter_labels_do_not_start_chapters() {
    let html = "<html><body><p><a href='#a'>第一章 启程</a></p>\
                <p><a href='#b'><span>第2章 暮色</span></a></p>\
                <p><a href='#c'>第三章 归途</a></p>\
                <p><a id='a'>第一章 启程</a></p></body></html>";
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
    let mut cfg = config();
    cfg.page.height = 600.;
    let whole = Layout::create_ex(&doc, None, &cfg, None).unwrap();
    assert_eq!(whole.pages().len(), 2);
    assert_eq!(whole.pages()[0].line_count, 3);
    assert!(!whole.page_structure(0).contains_title);
    assert!(whole.page_structure(1).contains_title);
    let mut pager = Pager::create(doc, None, &cfg).unwrap();
    for index in [1, 0, 1] {
        let page = pager.get(index, None).unwrap();
        assert_eq!(page.page_structure(0).contains_title, index == 1);
        assert_eq!(page.pages()[0].start, whole.pages()[index].start);
    }
}

#[test]
fn synthetic_titles_and_rules_survive_backward_seeks() {
    use exreader_reflow::BlockKind;
    // Books keep their source lines. Standalone HTML folds them.
    let book = "<FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0'><body><section>\
                <p>先前的段落。\n第二章　旅途\r\n______\n　　新的段落。</p></section></body></FictionBook>";
    let doc = Arc::new(exreader_formats::open_memory(Format::Fb2, book.as_bytes()).unwrap());
    let whole = Layout::create_ex(&doc, None, &config(), None).unwrap();
    let kinds: Vec<_> = whole.blocks().iter().map(|b| b.kind).collect();
    assert_eq!(
        kinds,
        [
            BlockKind::Body,
            BlockKind::Title,
            BlockKind::Ornament,
            BlockKind::Body
        ]
    );
    let mut pager = Pager::create(doc, None, &config()).unwrap();
    for index in [1, 0, 1] {
        let page = pager.get(index, None).unwrap();
        let info = page.page_structure(0);
        assert_eq!(info.contains_title, index == 1);
        assert_eq!(info.chapter_index, index + 1);
    }
}

#[test]
fn class_tokens_match_whole_words_and_explicit_indents_win() {
    let html = "<html><body><p class='chapter-title-extra'>普通段落</p><p class='chapter-title heading'>标题</p><p>正文部分</p></body></html>";
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    for (css, indent) in [
        ("", 28.),
        ("body{text-indent:0}", 0.),
        ("p{text-indent:1em}", 14.),
    ] {
        let cfg = LayoutConfig {
            user_css: Some(css.to_owned()),
            ..config()
        };
        let whole = Layout::create_ex(&doc, None, &cfg, None).unwrap();
        assert_eq!(whole.pages().len(), 2);
        assert!(!whole.page_structure(0).contains_title);
        assert!(whole.page_structure(1).contains_title);
        let lines = whole.lines();
        assert_eq!(lines[0].x - lines[1].x, indent);
        assert_eq!(lines[2].x - lines[1].x, indent);
    }
}

#[test]
fn cached_page_only_retains_visible_bitmaps() {
    use exreader_core::{
        bitmap::Bitmap,
        document::{
            Attribute, ChapterInput, Document, DocumentInput, NodeInput, NodeKind, ResourceInput,
        },
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    let node = |kind, parent, attrs: Vec<(&str, String)>| NodeInput {
        kind,
        parent,
        name: None,
        text: None,
        attributes: attrs
            .into_iter()
            .map(|(name, value)| Attribute {
                name: name.into(),
                value,
            })
            .collect(),
    };
    let mut nodes = vec![
        node(NodeKind::Document, None, vec![]),
        node(NodeKind::Chapter, Some(0), vec![]),
    ];
    let mut resources = vec![];
    for i in 0..3 {
        let path = format!("pic{i}.data");
        let parent = nodes.len();
        nodes.push(node(
            NodeKind::Paragraph,
            Some(1),
            vec![("style", "page-break-before:always".into())],
        ));
        nodes.push(node(
            NodeKind::Image,
            Some(parent),
            vec![("src", path.clone())],
        ));
        resources.push(ResourceInput {
            id: path.clone(),
            path,
            media_type: "image/custom".into(),
            properties: String::new(),
            data: Some(vec![i]),
        });
    }
    let doc = Document::create(&DocumentInput {
        nodes,
        resources,
        chapters: vec![ChapterInput {
            id: "body".into(),
            path: "book.xhtml".into(),
            root: 1,
            in_reading_order: true,
        }],
        ..Default::default()
    })
    .unwrap();
    let doc = Arc::new(doc);
    // Small images survive eviction from the one-page layout cache. An
    // image larger than the reuse window is released on the following miss.
    for (side, decodes) in [(8_u32, 3), (1536, 4)] {
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let cfg = LayoutConfig {
            decode_image: Some(Arc::new(move |data, _| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(Bitmap {
                    width: side,
                    height: side,
                    stride: 4 * side,
                    channels: 4,
                    pixels: vec![data[0]; (side * side * 4) as usize],
                })
            })),
            ..config()
        };
        let mut pager = Pager::create(doc.clone(), None, &cfg).unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 0);
        for index in [0, 1, 2, 2, 0] {
            let page = pager.get(index, None).unwrap();
            assert_eq!(page.images().len(), 1);
            assert_eq!(page.images()[0].1.pixels[0] as usize, index);
            assert_eq!(page.glyphs(), []);
        }
        assert_eq!(count.load(Ordering::Relaxed), decodes);
    }
}

#[test]
fn list_labels_are_not_inserted_into_projected_text() {
    let doc = exreader_formats::open_memory(
        Format::Html,
        b"<html><body><ol><li>One</li><li>Two</li></ol></body></html>",
    )
    .unwrap();
    let layout = Layout::create_ex(&doc, None, &config(), None).unwrap();
    assert_ne!(layout.glyphs(), []);
    assert!(
        layout
            .glyphs()
            .iter()
            .all(|g| g.start < g.end && g.end <= doc.text().len())
    );
}
