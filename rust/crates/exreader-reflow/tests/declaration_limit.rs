// SPDX-License-Identifier: MIT
//! SDK value slots count bytes after removing the priority marker.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig};
use std::{
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn face(origin: &str, declarations: &str) -> usize {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../bindings/assets/NotoSans-Regular.ttf");
    let font = Arc::new(FontSet::open(&path).unwrap());
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    // The descriptor exceeds the ordinary declaration limit. Its second
    // source must remain available even when the first is missing.
    let sources = format!("url({}.ttf),url(t.ttf)", "a".repeat(125));
    let rule = format!("p{{{declarations}}}");
    let inline = if origin == "inline" { declarations } else { "" };
    let embedded = if origin == "style" { rule.as_str() } else { "" };
    let external = if origin == "link" { rule.as_str() } else { "" };
    let page = format!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style>@font-face{{font-family:Test;src:{sources}}}{embedded}</style><link rel="stylesheet" href="x.css"/></head><body><p style='{inline}'>A</p></body></html>"#
    );
    for (name, text) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "a.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><item id="ft" href="t.ttf" media-type="font/ttf"/><item id="css" href="x.css" media-type="text/css"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        ("a.xhtml", page.as_str()),
        ("x.css", external),
    ] {
        book.start_file(name, SimpleFileOptions::default()).unwrap();
        book.write_all(text.as_bytes()).unwrap();
    }
    book.start_file("t.ttf", SimpleFileOptions::default())
        .unwrap();
    book.write_all(&std::fs::read(path).unwrap()).unwrap();
    let data = book.finish().unwrap().into_inner();
    let doc = exreader_formats::open_memory(Format::Epub, &data).unwrap();
    let cfg = LayoutConfig {
        user_css: (origin == "user").then_some(rule),
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(font), &cfg, None)
        .unwrap()
        .glyphs()[0]
        .font_index as usize
}

#[test]
fn declaration_boundaries_preserve_the_previous_winner() {
    for origin in ["inline", "style", "link", "user"] {
        for (size, expected) in [(127, 1), (128, 0)] {
            let value = format!(
                "Test, \"{}{}\"",
                "\u{754c}".repeat(39),
                "x".repeat(size - 125)
            );
            assert_eq!(value.len(), size);
            let rule = format!("font-family:  {value}  ! ImPoRtAnT  ;font-family:Missing");
            assert_eq!(face(origin, &rule), expected, "{origin} {size}");
        }
        let value = format!("Missing, \"{}\"", "x".repeat(117));
        assert_eq!(value.len(), 128);
        assert_eq!(
            face(
                origin,
                &format!("font-family:Test;font-family:{value}!important")
            ),
            1,
            "{origin}"
        );
    }
}
