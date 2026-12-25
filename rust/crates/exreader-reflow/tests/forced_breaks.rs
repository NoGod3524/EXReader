// SPDX-License-Identifier: MIT
//! A forced break can follow an advance without any glyph or painted box.
use exreader_core::error::Format;
use exreader_reflow::{Layout, LayoutConfig, LayoutOptions, Pager};
use std::{
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn sample() -> Arc<exreader_core::document::Document> {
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
        (
            "a.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><div><p>A</p><p>B</p></div></body></html>"#,
        ),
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

#[test]
fn explicit_break_after_blank_space_consumes_the_start_margin() {
    let doc = sample();
    for (css, expected, first_y) in [
        (
            "div{padding-top:3em}p{page-break-before:always}",
            &[0, 1, 1][..],
            36.,
        ),
        (
            "div{margin-top:3em}p{break-before:page}",
            &[0, 1, 1][..],
            36.,
        ),
        (
            "p{page-break-before:always;margin-top:3em}",
            &[1, 1][..],
            108.,
        ),
        ("div{padding-top:3em}", &[2][..], 108.),
        (
            "div{padding-top:3em}p{page-break-before:always;margin-top:1em}",
            &[0, 1, 1][..],
            36.,
        ),
    ] {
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
        let all = Layout::create_ex(&doc, None, &cfg, None).unwrap();
        let mut pager = Pager::create(doc.clone(), None, &cfg).unwrap();
        assert_eq!(all.pages().len(), expected.len(), "{css}");
        assert!((all.lines()[0].y - first_y).abs() < 0.001, "{css}");
        if expected.len() > 1 {
            assert!((all.lines()[1].y - 36.).abs() < 0.001, "{css}");
        }
        for (i, &line_count) in expected.iter().enumerate() {
            let page = pager.next(None).unwrap().unwrap();
            assert_eq!(page.lines().len(), line_count, "{css}");
            let stored = all.pages()[i];
            assert_eq!(stored.line_count, line_count, "{css}");
            assert_eq!(
                (page.pages()[0].start, page.pages()[0].end),
                (stored.start, stored.end),
                "{css}"
            );
            if line_count == 0 {
                assert_eq!((stored.start, stored.end), (0, 0));
            }
            for (line, original) in page.lines().iter().zip(&all.lines()[stored.line_start..]) {
                assert!((line.y - original.y).abs() < 0.001, "{css}");
            }
        }
        assert!(pager.next(None).unwrap().is_none());
    }
}

#[test]
fn first_child_break_uses_the_float_local_origin() {
    let doc = sample();
    for (side, padding, page_count, y) in [
        ("left", 0, 1, 60.),
        ("right", 0, 1, 60.),
        ("left", 12, 2, 36.),
    ] {
        let cfg = LayoutConfig {
            page: LayoutOptions {
                width: 720.,
                height: 1040.,
                margin: 36.,
                font_size: 24.,
                line_height: 1.3,
                paragraph_spacing: 10.,
            },
            user_css: Some(format!(
                "body{{margin:1em auto;background:#abc;float:{side};padding-top:{padding}px}}div{{page-break-before:always}}"
            )),
            ..LayoutConfig::default()
        };
        let all = Layout::create_ex(&doc, None, &cfg, None).unwrap();
        let mut pager = Pager::create(doc.clone(), None, &cfg).unwrap();
        assert_eq!(all.pages().len(), page_count);
        assert!((all.lines()[0].y - y).abs() < 0.001);
        if page_count == 2 {
            assert_eq!(pager.next(None).unwrap().unwrap().lines(), []);
        }
        let page = pager.next(None).unwrap().unwrap();
        assert_eq!(page.lines().len(), 2);
        assert!((page.lines()[0].y - y).abs() < 0.001);
        assert!(pager.next(None).unwrap().is_none());
    }
}
