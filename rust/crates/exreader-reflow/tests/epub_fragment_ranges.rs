// SPDX-License-Identifier: MIT
//! EPUB page starts distinguish first-line breaks and resumed structural blocks.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn sample(body: &str) -> Arc<exreader_core::document::Document> {
    let html = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "a.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        ("a.xhtml", html.as_str()),
    ] {
        book.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        book.write_all(text.as_bytes()).unwrap();
    }
    let data = book.finish().unwrap().into_inner();
    Arc::new(exreader_formats::open_memory(Format::Epub, &data).unwrap())
}

fn layout_and_replay(body: &str, css: &str) -> Layout {
    let doc = sample(body);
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
        user_css: Some(css.to_owned()),
        ..LayoutConfig::default()
    };
    let all = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
    let mut pager = Pager::create(doc, Some(font), &cfg).unwrap();
    for expected in all.pages() {
        let page = pager.next(None).unwrap().unwrap();
        let actual = page.pages()[0];
        assert_eq!(
            (actual.start, actual.end, actual.line_count),
            (expected.start, expected.end, expected.line_count),
            "{css}"
        );
        for b in page.boxes() {
            assert!(
                actual.start <= b.start && b.end <= actual.end,
                "{css} {b:?}"
            );
        }
    }
    assert!(pager.next(None).unwrap().is_none());
    all
}

#[test]
fn decoration_does_not_extend_a_new_epub_page_to_the_previous_separator() {
    let body = format!("<div>{}</div>", "<p>ABC</p>".repeat(50));
    for css in [
        "",
        "div{background:white}",
        "p{background:white}",
        "body{background:white}",
    ] {
        let all = layout_and_replay(&body, css);
        let ranges = all
            .pages()
            .iter()
            .map(|p| (p.start, p.end))
            .collect::<Vec<_>>();
        assert_eq!(ranges, [(0, 87), (88, 175), (176, 199)], "{css}");
    }
}
#[test]
fn page_break_in_empty_cell_resumes_after_the_top_margin() {
    let body = "<table><tbody><tr><td><p>A</p></td><td><p></p></td></tr><tr><td><p>C</p></td><td><p>D</p></td></tr></tbody></table>";
    for (margin, y) in [(862, 96.), (870, 126.)] {
        let css = format!(
            "table{{display:block;margin-top:{margin}px}}td{{padding:6px 12px}}p{{margin:24px 0}}"
        );
        let all = layout_and_replay(body, &css);
        assert_eq!(all.pages().len(), 2);
        assert_eq!((all.pages()[1].start, all.pages()[1].end), (1, 5));
        assert!((all.lines()[1].y - y).abs() < 0.001, "{margin}");
    }
}
