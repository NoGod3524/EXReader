// SPDX-License-Identifier: MIT
//! Explicit HTML table groups establish alignment before the CSS cascade.
use exreader_core::document::Document;
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, Pager};
use std::io::{Cursor, Write};
use std::sync::Arc;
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

#[test]
fn table_cells_inherit_computed_alignment_from_rows_and_groups() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let cfg = LayoutConfig {
        user_css: Some("table{width:100%;border-spacing:0}td{padding:0;line-height:40px}".into()),
        ..LayoutConfig::default()
    };
    for (group, section, row, cell, shift) in [
        ("", "", "", "", 0.),
        ("tbody", "", "", "", 20.),
        ("thead", "", "", "", 20.),
        ("tfoot", "", "", "", 20.),
        ("tbody", " style='vertical-align:bottom'", "", "", 40.),
        ("tbody", "", " style='vertical-align:top'", "", 0.),
        (
            "tbody",
            "",
            " valign='bottom'",
            " style='vertical-align:top'",
            0.,
        ),
        (
            "tbody",
            " valign='top'",
            " style='vertical-align:bottom'",
            "",
            40.,
        ),
        ("tbody", " valign='top'", " valign='bottom'", "", 40.),
        (
            "tbody",
            "",
            "",
            " valign='bottom' style='vertical-align:middle'",
            20.,
        ),
    ] {
        let tr = format!("<tr{row}><td>A<br/>B</td><td{cell}>C</td></tr>");
        let content = if group.is_empty() {
            tr
        } else {
            format!("<{group}{section}>{tr}</{group}>")
        };
        let doc = book(&format!("<table>{content}</table>"));
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let mut pager = Pager::create(doc, Some(font.clone()), &cfg).unwrap();
        let page = pager.next(None).unwrap().unwrap();
        let lines = layout.lines();
        assert_eq!(lines, page.lines());
        assert_eq!(lines.len(), 3);
        assert!((lines[2].y - lines[0].y - shift).abs() < 0.01, "{content}");
    }
}
