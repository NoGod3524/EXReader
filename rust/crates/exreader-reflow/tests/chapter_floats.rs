// SPDX-License-Identifier: MIT
//! A floated chapter ends in front of the next chapter.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, LayoutConfig, LayoutOptions, Pager};
use std::{
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn the_next_chapter_starts_behind_the_last_page_of_a_long_float() {
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, data: &str| {
        book.start_file(name, SimpleFileOptions::default()).unwrap();
        book.write_all(data.as_bytes()).unwrap();
    };
    add("mimetype", "application/epub+zip");
    add(
        "META-INF/container.xml",
        r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
    );
    add(
        "a.opf",
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><item id="b" href="b.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/><itemref idref="b"/></spine></package>"#,
    );
    let first = "<p>word word word word word word</p>".repeat(30);
    for (name, body) in [("a.xhtml", first.as_str()), ("b.xhtml", "<p>next</p>")] {
        let page = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style>body{{float:left}}</style></head><body>{body}</body></html>"#
        );
        add(name, &page);
    }
    let data = book.finish().unwrap().into_inner();
    let doc = Arc::new(exreader_formats::open_memory(Format::Epub, &data).unwrap());
    let font = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../bindings/assets/NotoSans-Regular.ttf");
    let font = Arc::new(FontSet::open(font).unwrap());
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 300.,
            height: 200.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        ..LayoutConfig::default()
    };
    let next = doc.text().find("next").unwrap();
    let mut pager = Pager::create(doc, Some(font), &config).unwrap();
    let mut pages = Vec::new();
    while let Some(page) = pager.next(None).unwrap() {
        pages.push(
            page.lines()
                .iter()
                .map(|line| line.start)
                .collect::<Vec<_>>(),
        );
    }
    assert!(pages.len() > 3, "{pages:?}");
    assert_eq!(pages.last().unwrap(), &[next]);
}
