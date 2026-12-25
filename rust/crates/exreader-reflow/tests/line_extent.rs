// SPDX-License-Identifier: MIT
//! A line is as tall as its own glyphs. The containing block adds no strut.
use exreader_core::{document::Document, error::Format};
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn book(body: &str) -> Arc<Document> {
    let page = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);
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
        ("a.xhtml", page.as_str()),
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

fn font() -> Arc<FontSet> {
    Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    )
}

fn config(height: f32, mode: &str) -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width: 400.,
            height,
            margin: 20.,
            font_size: 24.,
            line_height: 2.,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!(
            "html{{writing-mode:{mode}}}p{{margin:0;font-size:24px}}span{{font-size:12px}}"
        )),
        ..LayoutConfig::default()
    }
}

#[test]
fn smaller_inline_text_does_not_inherit_the_block_line_height() {
    let doc = book(
        "<p><span>ABC</span></p><p><span>ABC</span>D</p>\
         <p><span>ABC</span><br/><span>XYZ</span><br/>D</p>",
    );
    let font = font();
    for (mode, vertical) in [("horizontal-tb", false), ("vertical-lr", true)] {
        let config = config(400., mode);
        let layout = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
        let mut at = 20.;
        assert_eq!(layout.lines().len(), 5, "{mode}");
        for (row, extent) in layout.lines().iter().zip([24., 48., 24., 24., 48.]) {
            let (start, size) = if vertical {
                (row.x, row.width)
            } else {
                (row.y, row.height)
            };
            assert!((start - at).abs() < 0.001, "{mode}: {start} {at}");
            assert!((size - extent).abs() < 0.001, "{mode}: {size} {extent}");
            at += extent;
        }
    }
}

#[test]
fn pages_fill_by_the_extent_of_their_lines() {
    let doc = book(&"<p><span>ABC</span></p>".repeat(8));
    let font = font();
    let config = config(200., "horizontal-tb");
    let all = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
    let mut pager = Pager::create(doc, Some(font), &config).unwrap();
    let mut rows = Vec::new();
    while let Some(page) = pager.next(None).unwrap() {
        rows.push(page.lines().len());
    }
    // Six 24 pixel lines fit in 160 pixels, but only three at 48 pixels.
    assert_eq!(rows, [6, 2]);
    assert_eq!(all.pages().len(), 2);
}
