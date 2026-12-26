// SPDX-License-Identifier: MIT

//! Regression tests for nested CSS table rows and case-sensitive `<link rel>` token matching.

use exreader_core::document::{
    Attribute, ChapterInput, Document, DocumentInput, NodeInput, NodeKind, ResourceInput, XHTML_NS,
};
use exreader_core::error::{Control, Format, Status};
use exreader_core::text::Direction;
use exreader_reflow::{
    BoxKind, CssDisplay, FontSet, Layout, LayoutConfig, LayoutOptions, Pager, StyleSheet,
    render_page_color,
};
use std::fmt::Write as _;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::Arc;
use zip::{ZipWriter, write::SimpleFileOptions};

fn fixture_font() -> Arc<FontSet> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../bindings/assets/NotoSans-Regular.ttf");
    Arc::new(FontSet::open(&path).expect("open NotoSans-Regular.ttf"))
}

fn build_epub(xhtml: &str, css: Option<&str>, extra_files: &[(&str, &[u8])]) -> Arc<Document> {
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    book.start_file("mimetype", stored).unwrap();
    book.write_all(b"application/epub+zip").unwrap();

    book.start_file("META-INF/container.xml", stored).unwrap();
    book.write_all(
        br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
    )
    .unwrap();

    let mut manifest =
        String::from(r#"<item id="ch1" href="chapter.xhtml" media-type="application/xhtml+xml"/>"#);
    if css.is_some() {
        manifest.push_str(r#"<item id="css1" href="style.css" media-type="text/css"/>"#);
    }
    for (idx, (path, _)) in extra_files.iter().enumerate() {
        let _ = write!(
            manifest,
            r#"<item id="extra{idx}" href="{path}" media-type="application/octet-stream"/>"#
        );
    }

    let opf = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest>{manifest}</manifest><spine><itemref idref="ch1"/></spine></package>"#
    );
    book.start_file("OEBPS/content.opf", stored).unwrap();
    book.write_all(opf.as_bytes()).unwrap();

    book.start_file("OEBPS/chapter.xhtml", stored).unwrap();
    book.write_all(xhtml.as_bytes()).unwrap();

    if let Some(css_text) = css {
        book.start_file("OEBPS/style.css", stored).unwrap();
        book.write_all(css_text.as_bytes()).unwrap();
    }
    for (path, bytes) in extra_files {
        book.start_file(format!("OEBPS/{path}"), stored).unwrap();
        book.write_all(bytes).unwrap();
    }

    let data = book.finish().unwrap().into_inner();
    Arc::new(exreader_formats::open_memory(Format::Epub, &data).expect("open synthetic epub"))
}

fn layout_cfg(width: f32, height: f32, user_css: Option<&str>) -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width,
            height,
            margin: 24.0,
            font_size: 16.0,
            line_height: 1.3,
            paragraph_spacing: 6.0,
        },
        document_css: true,
        user_css: user_css.map(str::to_owned),
        ..LayoutConfig::default()
    }
}

fn visible_text_count(doc: &Document, layout: &Layout, needle: &str) -> usize {
    let text = doc.text();
    let Some(start) = text.find(needle) else {
        panic!("needle {needle:?} missing from projected text {text:?}");
    };
    let end = start + needle.len();
    layout
        .glyphs()
        .iter()
        .filter(|g| {
            g.start >= start && g.end <= end && (g.flags & exreader_reflow::GLYPH_HIDDEN) == 0
        })
        .count()
}

fn emitted_non_ws_bytes(doc: &Document, layout: &Layout) -> usize {
    let raw = doc.text().as_bytes();
    let mut covered = vec![false; raw.len()];
    for g in layout.glyphs() {
        if (g.flags & exreader_reflow::GLYPH_HIDDEN) != 0 || g.start >= g.end || g.end > raw.len() {
            continue;
        }
        for (idx, flag) in covered[g.start..g.end].iter_mut().enumerate() {
            let b = raw[g.start + idx];
            if (b & 0xc0) != 0x80 && b > 32 {
                *flag = true;
            }
        }
    }
    covered.into_iter().filter(|&b| b).count()
}

fn total_non_ws_bytes(doc: &Document) -> usize {
    doc.text()
        .as_bytes()
        .iter()
        .filter(|&&b| (b & 0xc0) != 0x80 && b > 32)
        .count()
}

#[test]
fn wrapped_css_table_rows_in_epub_preserve_all_text_and_anchors() {
    let css = r"
        .ListBox { display: table; width: 100%; }
        .ContentRow { display: table-row; }
        .Label { display: table-cell; width: 48px; }
        .Content { display: table-cell; }
    ";
    let xhtml = r#"<html xmlns="http://www.w3.org/1999/xhtml">
        <head><link rel="stylesheet" href="style.css"/></head>
        <body>
            <p>Lead paragraph</p>
            <div class="ListBox">
                <ol>
                    <li class="ContentRow">
                        <div class="Label">1.</div>
                        <div class="Content"><p>Wrapped row inside list</p></div>
                    </li>
                    <li class="ContentRow">
                        <div class="Label">2.</div>
                        <div class="Content"><p>Second wrapped row</p></div>
                    </li>
                </ol>
            </div>
            <p>Tail paragraph</p>
        </body>
    </html>"#;

    let doc = build_epub(xhtml, Some(css), &[]);
    let font = fixture_font();
    let cfg = layout_cfg(420.0, 640.0, None);
    let whole = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();

    assert_eq!(emitted_non_ws_bytes(&doc, &whole), total_non_ws_bytes(&doc));
    assert!(visible_text_count(&doc, &whole, "Wrapped") >= 7);
    assert!(visible_text_count(&doc, &whole, "Second") >= 6);
    assert_eq!(
        whole
            .boxes()
            .iter()
            .filter(|b| b.kind == BoxKind::Cell)
            .count(),
        4
    );

    // Cell positions confirm two-column horizontal table layout rather than stacked blocks.
    let cells: Vec<_> = whole
        .boxes()
        .iter()
        .filter(|b| b.kind == BoxKind::Cell)
        .collect();
    assert!(cells[1].x > cells[0].x + cells[0].width - 0.5);
    assert!((cells[0].y - cells[1].y).abs() < 0.5);
    assert!(cells[2].y > cells[0].y);

    // Anchors and streaming pager parity match whole-document layout.
    let page0 = &whole.pages()[0];
    assert_eq!(page0.start, 0);
    assert_eq!(page0.end, doc.text().len());

    let mut pager = Pager::create(doc.clone(), Some(font), &cfg).unwrap();
    let streamed = pager.next(None).unwrap().unwrap();
    assert!(pager.next(None).unwrap().is_none());
    assert_eq!(whole.lines(), streamed.lines());
    let img_whole = render_page_color(&whole, None, 0).unwrap();
    let img_stream = render_page_color(&streamed, None, 0).unwrap();
    assert_eq!(img_whole.pixels, img_stream.pixels);
}

#[test]
fn deeply_wrapped_rows_and_row_group_containers_work() {
    let css = r"
        .tbl { display: table; }
        .rg { display: table-row-group; }
        .row { display: table-row; }
        .cell { display: table-cell; }
    ";
    let xhtml = r#"<html xmlns="http://www.w3.org/1999/xhtml">
        <head><link rel="stylesheet" href="style.css"/></head>
        <body>
            <div class="tbl">
                <div><section><div class="rg"><div>
                    <div class="row"><div class="cell">AlphaCell</div><div class="cell">BetaCell</div></div>
                </div></div></section></div>
            </div>
        </body>
    </html>"#;

    let doc = build_epub(xhtml, Some(css), &[]);
    let cfg = layout_cfg(420.0, 400.0, None);
    let layout = Layout::create_ex(&doc, Some(fixture_font()), &cfg, None).unwrap();
    assert_eq!(
        emitted_non_ws_bytes(&doc, &layout),
        total_non_ws_bytes(&doc)
    );
    assert_eq!(visible_text_count(&doc, &layout, "AlphaCell"), 9);
    assert_eq!(visible_text_count(&doc, &layout, "BetaCell"), 8);
}

#[test]
fn rows_keep_document_order_and_a_leading_header_repeats() {
    let body_rows = (0..10).fold(String::new(), |mut rows, i| {
        let _ = write!(rows, "<div><tr><td>BodyRow{i}</td></tr></div>");
        rows
    });
    let head = "<thead><div><tr><th>HeaderRow</th></tr></div></thead>";
    let foot = "<tfoot><div><tr><td>FooterRow</td></tr></div></tfoot>";
    let body = format!("<tbody>{body_rows}</tbody>");
    let cfg = layout_cfg(300.0, 140.0, Some("table{width:200px}td,th{height:24px}"));
    let open = |rows: &str| {
        let doc = build_epub(
            &format!(
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><table>{rows}</table></body></html>"#
            ),
            None,
            &[],
        );
        let layout = Layout::create_ex(&doc, Some(fixture_font()), &cfg, None).unwrap();
        assert!(layout.pages().len() >= 3);
        (doc, layout)
    };
    let glyphs = |doc: &Document, layout: &Layout, text: &str, page: usize| {
        let start = doc.text().find(text).unwrap();
        let range = start..start + text.len();
        layout
            .glyphs()
            .iter()
            .filter(|g| g.page == page && range.contains(&g.start))
            .count()
    };

    let (doc, layout) = open(&format!("{head}{body}{foot}"));
    for page in 0..layout.pages().len() {
        assert_eq!(glyphs(&doc, &layout, "HeaderRow", page), 9, "page {page}");
    }
    assert_eq!(
        glyphs(&doc, &layout, "FooterRow", layout.pages().len() - 1),
        9
    );

    // Like the native reader, a footer in front stays there. The header is
    // then an ordinary row.
    let (doc, layout) = open(&format!("{foot}{head}{body}"));
    assert_eq!(
        layout.lines()[0].start,
        doc.text().find("FooterRow").unwrap()
    );
    for page in 0..layout.pages().len() {
        let expected = if page == 0 { 9 } else { 0 };
        assert_eq!(
            glyphs(&doc, &layout, "HeaderRow", page),
            expected,
            "page {page}"
        );
    }
}

#[test]
fn nested_tables_are_not_double_visited_and_hidden_or_non_row_subtrees_are_skipped() {
    let css = r"
        .outer { display: table; }
        .inner-css { display: table; }
        .row { display: table-row; }
        .cell { display: table-cell; }
        .hide { display: none; }
    ";
    let xhtml = r#"<html xmlns="http://www.w3.org/1999/xhtml">
        <head><link rel="stylesheet" href="style.css"/></head>
        <body>
            <div class="outer">
                <div class="hide"><div class="row"><div class="cell">HiddenCss</div></div></div>
                <div hidden="hidden"><div class="row"><div class="cell">HiddenAttr</div></div></div>
                <template><div class="row"><div class="cell">TemplateRow</div></div></template>
                <object><div class="row"><div class="cell">ObjectFallback</div></div></object>
                <div><table><tr><td>StraySemanticTable</td></tr></table></div>
                <div><table style="display:block"><tr><td>RestyledSemanticTable</td></tr></table></div>
                <div><div class="inner-css"><div class="row"><div class="cell">StrayCssTable</div></div></div></div>
                <div>
                    <div class="row">
                        <div class="cell">
                            OuterCell
                            <table><tr><td>NestedInCell</td></tr></table>
                        </div>
                        <div class="row"><div class="cell">RowInsideRow</div></div>
                    </div>
                </div>
            </div>
        </body>
    </html>"#;

    let doc = build_epub(xhtml, Some(css), &[]);
    let cfg = layout_cfg(480.0, 640.0, None);
    let layout = Layout::create_ex(&doc, Some(fixture_font()), &cfg, None).unwrap();

    // Visible outer cell and nested table inside cell each appear exactly once.
    assert_eq!(
        visible_text_count(&doc, &layout, "OuterCell"),
        "OuterCell".len()
    );
    assert_eq!(
        visible_text_count(&doc, &layout, "NestedInCell"),
        "NestedInCell".len()
    );

    // Hidden, unprojected, stray nested-table, and row-inside-row nodes produce zero glyphs.
    for skipped in [
        "HiddenCss",
        "StraySemanticTable",
        "RestyledSemanticTable",
        "StrayCssTable",
        "RowInsideRow",
    ] {
        assert_eq!(
            visible_text_count(&doc, &layout, skipped),
            0,
            "{skipped} should not be emitted"
        );
    }
    // HiddenAttr, TemplateRow, ObjectFallback are absent from projected text entirely.
    for absent in ["HiddenAttr", "TemplateRow", "ObjectFallback"] {
        assert!(!doc.text().contains(absent), "{absent} should not project");
    }
}

#[test]
fn table_only_without_rows_and_rows_only_without_table_match_controls() {
    // Table without any display:table-row descendants produces no table rows.
    let table_only_css = ".t { display: table; } .c { display: table-cell; }";
    let table_only_xhtml = r#"<html xmlns="http://www.w3.org/1999/xhtml">
        <head><link rel="stylesheet" href="style.css"/></head>
        <body><p>Before</p><div class="t"><div><div class="c">NoRowHere</div></div></div><p>After</p></body>
    </html>"#;
    let doc_to = build_epub(table_only_xhtml, Some(table_only_css), &[]);
    let layout_to = Layout::create_ex(
        &doc_to,
        Some(fixture_font()),
        &layout_cfg(400.0, 400.0, None),
        None,
    )
    .unwrap();
    assert_eq!(visible_text_count(&doc_to, &layout_to, "Before"), 6);
    assert_eq!(visible_text_count(&doc_to, &layout_to, "After"), 5);
    assert_eq!(visible_text_count(&doc_to, &layout_to, "NoRowHere"), 0);

    // display:table-row without an ancestor display:table stays in ordinary flow.
    let rows_only_css = ".r { display: table-row; } .c { display: table-cell; }";
    let rows_only_xhtml = r#"<html xmlns="http://www.w3.org/1999/xhtml">
        <head><link rel="stylesheet" href="style.css"/></head>
        <body><div class="r"><div class="c">StandaloneRow</div></div></body>
    </html>"#;
    let doc_ro = build_epub(rows_only_xhtml, Some(rows_only_css), &[]);
    let layout_ro = Layout::create_ex(
        &doc_ro,
        Some(fixture_font()),
        &layout_cfg(400.0, 400.0, None),
        None,
    )
    .unwrap();
    assert_eq!(
        visible_text_count(&doc_ro, &layout_ro, "StandaloneRow"),
        "StandaloneRow".len()
    );
}

#[test]
fn wrapped_table_respects_row_limit_and_cancellation() {
    // 4097 wrapped rows must hit the 4096 row limit cleanly.
    let mut rows = String::new();
    for _ in 0..4097 {
        rows.push_str("<div class=\"r\"><div class=\"c\">x</div></div>");
    }
    let xhtml = format!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml">
            <head><link rel="stylesheet" href="style.css"/></head>
            <body><div class="t"><div>{rows}</div></div></body>
        </html>"#
    );
    let css = ".t{display:table}.r{display:table-row}.c{display:table-cell}";
    let doc = build_epub(&xhtml, Some(css), &[]);
    let err = Layout::create_ex(
        &doc,
        Some(fixture_font()),
        &layout_cfg(400.0, 400.0, None),
        None,
    )
    .expect_err("4097 wrapped rows must fail with limit");
    assert_eq!(err.status, Status::Limit);

    // Pre-cancelled control stops layout with Status::Cancelled.
    let cancel_now = || true;
    let control = Control {
        cancelled: Some(&cancel_now),
        progress: None,
    };
    let small = build_epub(
        r#"<html xmlns="http://www.w3.org/1999/xhtml">
            <head><link rel="stylesheet" href="style.css"/></head>
            <body><div class="t"><div><div class="r"><div class="c">ok</div></div></div></div></body>
        </html>"#,
        Some(css),
        &[],
    );
    let err = Layout::create_ex(
        &small,
        Some(fixture_font()),
        &layout_cfg(400.0, 400.0, None),
        Some(&control),
    )
    .expect_err("cancelled control must stop layout");
    assert_eq!(err.status, Status::Cancelled);
}

#[test]
fn linked_stylesheet_rel_requires_exact_lowercase_whitespace_token() {
    let css = ".Secret { display: none; }";
    let cases = [
        // Matching forms (exact lowercase token separated by ASCII whitespace):
        ("stylesheet", true),
        ("alternate stylesheet", true),
        ("stylesheet alternate", true),
        (" \t\n\r\x0cstylesheet\t ", true),
        ("preload   stylesheet   custom", true),
        // Non-matching forms (wrong case, prefix/suffix, punctuation, non-ASCII-ws):
        ("styleSheet", false),
        ("STYLESHEET", false),
        ("Stylesheet", false),
        ("alternate styleSheet", false),
        ("notstylesheet", false),
        ("stylesheet2", false),
        ("stylesheets", false),
        ("alternate,stylesheet", false),
        ("stylesheet;", false),
        ("stylesheet/css", false),
        ("\x0bstylesheet", false),
        ("", false),
    ];

    let font = fixture_font();
    for (rel, should_load) in cases {
        let escaped_rel = rel
            .replace('\n', "&#10;")
            .replace('\r', "&#13;")
            .replace('\t', "&#9;")
            .replace('\x0c', " ");
        // Also test raw form feed when present by checking non-XML-illegal whitespace.
        // Note: XML 1.0 forbids raw U+000B/U+000C in XML documents, so for those we
        // test via HTML format below; here keep XML-valid encodings.
        if rel.contains('\x0b') || rel.contains('\x0c') {
            continue;
        }
        let xhtml = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml">
                <head><link rel="{escaped_rel}" href="style.css"/></head>
                <body><p>Visible</p><div class="Secret">HiddenIfLoaded</div></body>
            </html>"#
        );
        let doc = build_epub(&xhtml, Some(css), &[]);

        // Check both standalone StyleSheet::compute and full Layout (SDK cascade).
        let sheet =
            StyleSheet::compute(&doc, 16.0, 1.3, 6.0, Direction::Ltr, true, None, None).unwrap();
        let secret_node = doc
            .nodes()
            .iter()
            .position(|n| n.attribute("class") == Some("Secret"))
            .expect("Secret node");
        assert_eq!(
            sheet.get(secret_node).display == CssDisplay::None,
            should_load,
            "StyleSheet::compute mismatch for rel={rel:?}"
        );

        let layout = Layout::create_ex(
            &doc,
            Some(font.clone()),
            &layout_cfg(400.0, 400.0, None),
            None,
        )
        .unwrap();
        let hidden_glyphs = visible_text_count(&doc, &layout, "HiddenIfLoaded");
        if should_load {
            assert_eq!(hidden_glyphs, 0, "rel={rel:?} should load stylesheet");
        } else {
            assert_eq!(
                hidden_glyphs,
                "HiddenIfLoaded".len(),
                "rel={rel:?} must not load stylesheet"
            );
        }
    }

    // Verify form-feed (0x0C, accepted by C ws()) vs vertical-tab (0x0B, rejected by C ws())
    // using an in-memory Document with raw link attributes.
    for (rel, should_load) in [("\x0cstylesheet\x0c", true), ("\x0bstylesheet", false)] {
        let doc = Document::create(&DocumentInput {
            title: String::new(),
            nodes: vec![
                NodeInput {
                    kind: NodeKind::Document,
                    parent: None,
                    name: None,
                    text: None,
                    attributes: Vec::new(),
                },
                NodeInput {
                    kind: NodeKind::Chapter,
                    parent: Some(0),
                    name: Some(format!("{XHTML_NS}html")),
                    text: None,
                    attributes: Vec::new(),
                },
                NodeInput {
                    kind: NodeKind::Element,
                    parent: Some(1),
                    name: Some(format!("{XHTML_NS}head")),
                    text: None,
                    attributes: Vec::new(),
                },
                NodeInput {
                    kind: NodeKind::Element,
                    parent: Some(2),
                    name: Some(format!("{XHTML_NS}link")),
                    text: None,
                    attributes: vec![
                        Attribute {
                            name: "rel".into(),
                            value: rel.into(),
                        },
                        Attribute {
                            name: "href".into(),
                            value: "style.css".into(),
                        },
                    ],
                },
                NodeInput {
                    kind: NodeKind::Element,
                    parent: Some(1),
                    name: Some(format!("{XHTML_NS}body")),
                    text: None,
                    attributes: Vec::new(),
                },
                NodeInput {
                    kind: NodeKind::Element,
                    parent: Some(4),
                    name: Some(format!("{XHTML_NS}div")),
                    text: None,
                    attributes: vec![Attribute {
                        name: "class".into(),
                        value: "Secret".into(),
                    }],
                },
                NodeInput {
                    kind: NodeKind::Text,
                    parent: Some(5),
                    name: None,
                    text: Some("SecretText".into()),
                    attributes: Vec::new(),
                },
            ],
            chapters: vec![ChapterInput {
                id: "ch1".into(),
                path: "OEBPS/chapter.xhtml".into(),
                root: 1,
                in_reading_order: true,
            }],
            resources: vec![ResourceInput {
                id: "css1".into(),
                path: "OEBPS/style.css".into(),
                media_type: "text/css".into(),
                properties: String::new(),
                data: Some(css.as_bytes().to_vec()),
            }],
        })
        .unwrap();

        let sheet =
            StyleSheet::compute(&doc, 16.0, 1.3, 6.0, Direction::Ltr, true, None, None).unwrap();
        assert_eq!(
            sheet.get(5).display == CssDisplay::None,
            should_load,
            "raw rel={rel:?}"
        );
    }
}

#[test]
fn rel_matching_preserves_user_css_font_face_and_case_sensitive_class_selectors() {
    let font_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../bindings/assets/NotoSans-Regular.ttf");
    let font_bytes = std::fs::read(&font_path).expect("read NotoSans-Regular.ttf");
    let css = r#"
        @font-face {
            font-family: "TestEmbedded";
            src: url("fonts/test.ttf");
        }
        .ExactCase { font-family: "TestEmbedded"; font-weight: bold; }
    "#;
    let xhtml = r#"<html xmlns="http://www.w3.org/1999/xhtml">
        <head><link rel="alternate stylesheet" href="style.css"/></head>
        <body>
            <p class="ExactCase">Matched</p>
            <p class="exactcase">Unmatched</p>
        </body>
    </html>"#;

    let doc = build_epub(xhtml, Some(css), &[("fonts/test.ttf", &font_bytes)]);
    let sheet = StyleSheet::compute(
        &doc,
        16.0,
        1.3,
        6.0,
        Direction::Ltr,
        true,
        Some(".exactcase { font-style: italic; }"),
        None,
    )
    .unwrap();

    let exact = doc
        .nodes()
        .iter()
        .position(|n| n.attribute("class") == Some("ExactCase"))
        .unwrap();
    let lower = doc
        .nodes()
        .iter()
        .position(|n| n.attribute("class") == Some("exactcase"))
        .unwrap();

    assert!(sheet.get(exact).bold);
    assert!(
        !sheet.get(lower).bold,
        "class matching must stay case-sensitive"
    );
    assert!(sheet.get(lower).italic, "user_css must still apply");
    assert_eq!(
        sheet.font_rules.len(),
        1,
        "@font-face must still be discovered"
    );
    assert_eq!(sheet.font_rules[0].family, "TestEmbedded");
}
