// SPDX-License-Identifier: MIT

//! Pre-paginated EPUB pages and reading-order spreads.

use exreader_core::error::Format;
use exreader_reflow::{
    FontSet, Layout, LayoutConfig, LayoutOptions, Pager, Publication, SPREAD_SINGLE, ViewportSource,
};
use std::fmt::Write as _;
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::Arc;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn book(direction: &str, spread: &str) -> Publication {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut add = |name: &str, content: &str| {
        zip.start_file(name, opt).expect("start EPUB member");
        zip.write_all(content.as_bytes())
            .expect("write EPUB member");
    };
    add("mimetype", "application/epub+zip");
    add(
        "META-INF/container.xml",
        r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
    );
    let mut items = String::new();
    let mut refs = String::new();
    for id in ["a", "b", "c", "d", "e"] {
        let name = format!("{id}.xhtml");
        write!(
            items,
            r#"<item id="{id}" href="{name}" media-type="application/xhtml+xml"/>"#
        )
        .expect("write manifest item");
        let prop = if id == "e" {
            "rendition:layout-reflowable"
        } else {
            ""
        };
        write!(refs, r#"<itemref idref="{id}" properties="{prop}"/>"#)
            .expect("write spine reference");
        add(
            &name,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head>
          <meta name="viewport" content="width=400,height=200"/>
          <style>body,div{margin:0} div{position:absolute;background-color:red}</style></head>
          <body><div style="right:20px;bottom:10px;width:200px;height:100px">
          <div id="child" style="background-color:blue;left:25%;top:10%;width:50%;height:30px">text</div>
          </div></body></html>"#,
        );
    }
    add(
        "book.opf",
        &format!(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
        <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">test</dc:identifier><dc:title>Fixed</dc:title><dc:language>en</dc:language>
        <meta property="rendition:layout">pre-paginated</meta><meta property="rendition:viewport">width=800,height=700</meta>
        <meta property="rendition:spread">{spread}</meta></metadata><manifest>{items}</manifest>
        <spine page-progression-direction="{direction}">{refs}</spine></package>"#
        ),
    );
    Publication::open_memory(
        Format::Epub,
        &zip.finish().expect("finish EPUB").into_inner(),
    )
    .expect("open EPUB")
}

#[test]
fn alternating_spreads_restart_after_recto_and_honor_none() {
    for direction in ["ltr", "rtl"] {
        let spreads = book(direction, "auto").spreads();
        let actual: Vec<_> = spreads
            .iter()
            .map(|s| {
                if direction == "ltr" {
                    (s.left, s.right, s.flags)
                } else {
                    (s.right, s.left, s.flags)
                }
            })
            .collect();
        assert_eq!(
            actual,
            [
                (None, Some(0), 0),
                (Some(1), Some(2), 0),
                (Some(3), None, 0),
                if direction == "ltr" {
                    (Some(4), None, SPREAD_SINGLE)
                } else {
                    (None, Some(4), SPREAD_SINGLE)
                }
            ]
        );
        let single = book(direction, "none").spreads();
        assert_eq!(single.len(), 5);
        assert!(
            single
                .iter()
                .enumerate()
                .all(|(i, s)| s.left == Some(i) && s.right.is_none() && s.flags == SPREAD_SINGLE)
        );
    }
}

#[test]
fn direct_and_paged_layout_use_identical_publisher_geometry() {
    let publication = book("ltr", "auto");
    let doc = publication.load(0).expect("load fixed chapter");
    let font = Arc::new(
        FontSet::open(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts/primary.ttf"),
        )
        .expect("primary font"),
    );
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 800.0,
            height: 800.0,
            margin: 24.0,
            font_size: 22.0,
            ..LayoutOptions::default()
        },
        document_css: false,
        user_css: Some("div {display:none}".to_owned()),
        ..LayoutConfig::default()
    };
    let direct = Layout::create_ex(&doc, Some(font.clone()), &config, None).expect("direct");
    let mut pager = Pager::create(doc.clone(), Some(font.clone()), &config).expect("pager");
    let page = pager.next(None).expect("page").expect("fixed page");
    assert!(pager.next(None).expect("end").is_none());
    let node = doc
        .nodes()
        .iter()
        .position(|n| n.attribute("id") == Some("child"))
        .expect("child");
    for layout in [&direct, &page] {
        let v = layout.fixed_viewport();
        assert_eq!(v.source, ViewportSource::Content);
        assert_eq!(
            (v.width, v.height, v.scale, v.x, v.y),
            (400.0, 200.0, 2.0, 0.0, 200.0)
        );
        let child = layout
            .boxes()
            .iter()
            .find(|b| b.node == node)
            .expect("nested absolute box");
        assert_eq!(
            (child.x, child.y, child.width, child.height),
            (460.0, 400.0, 200.0, 60.0)
        );
        let bitmap =
            exreader_reflow::render_page_color(layout, None, 0).expect("render fixed page");
        for (x, color) in [(640, [0, 0, 255, 255]), (700, [255, 0, 0, 255])] {
            let offset = 440 * bitmap.stride as usize + x * 4;
            assert_eq!(&bitmap.pixels[offset..offset + 4], &color);
        }
        assert!((layout.glyphs()[0].size - 32.0).abs() < 0.01);
    }
    let reflow = publication.load(4).expect("load reflow chapter");
    let layout = Layout::create_ex(&reflow, Some(font), &config, None).expect("reflow");
    assert!(!layout.fixed_viewport().fixed);
}
