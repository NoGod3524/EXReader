// SPDX-License-Identifier: MIT
//! Lines around floats, measured with the native SDK on the same input.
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

#[test]
fn missing_images_do_not_extrapolate_an_unspecified_dimension() {
    let doc = sample(
        "<img src='one.jpg' width='1600'/><img src='two.jpg' height='800'/>\
         <img src='three.jpg' width='60'/><img src='four.jpg' width='200' height='100'/>",
    );
    let cfg = LayoutConfig {
        page: LayoutOptions {
            width: 600.,
            height: 800.,
            margin: 0.,
            font_size: 18.,
            line_height: 1.5,
            paragraph_spacing: 5.,
        },
        ..LayoutConfig::default()
    };
    let check = |layout: &Layout| {
        let sizes: Vec<_> = layout
            .boxes()
            .iter()
            .filter(|b| b.kind == exreader_reflow::BoxKind::Image)
            .map(|b| (b.width, b.height))
            .collect();
        assert_eq!(sizes, [(160., 80.), (160., 80.), (60., 30.), (200., 100.)]);
    };
    let whole = Layout::create_ex(&doc, None, &cfg, None).unwrap();
    check(&whole);
    let mut pager = Pager::create(doc, None, &cfg).unwrap();
    check(&pager.get(0, None).unwrap());
}

/// Page, source range and position of every line, equal in both pagers.
#[allow(clippy::cast_possible_truncation)]
fn lines(body: &str) -> Vec<(usize, usize, usize, i32, i32)> {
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
            width: 200.,
            height: 100.,
            margin: 10.,
            font_size: 14.,
            line_height: 20. / 14.,
            paragraph_spacing: 0.,
        },
        user_css: Some("*{margin:0;padding:0}".to_owned()),
        ..LayoutConfig::default()
    };
    let positions = |layout: &Layout, page: Option<usize>| -> Vec<_> {
        layout
            .lines()
            .iter()
            .map(|l| {
                let page = page.unwrap_or(l.page);
                (page, l.start, l.end, l.x.round() as i32, l.y.round() as i32)
            })
            .collect()
    };
    let whole = positions(
        &Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap(),
        None,
    );
    let mut pager = Pager::create(doc, Some(font), &cfg).unwrap();
    let mut streamed = Vec::new();
    let mut page = 0;
    while let Some(layout) = pager.next(None).unwrap() {
        streamed.extend(positions(&layout, Some(page)));
        page += 1;
    }
    assert_eq!(whole, streamed);
    whole
}

#[test]
fn a_float_continues_over_pages_beside_and_after_the_text() {
    let words = "word ".repeat(30);
    let all = lines(&format!(
        "<div style=\"float:left;width:60px\">{words}</div><p>{words}</p>"
    ));
    // Four lines of the float come first on each page.
    let float: Vec<_> = all.iter().filter(|l| l.3 == 10).collect();
    assert_eq!(float.len(), 30);
    for (i, line) in float.into_iter().enumerate() {
        assert_eq!((line.0, line.1), (i / 4, i * 5));
        assert_eq!(line.4, 10 + 20 * i32::try_from(i % 4).unwrap());
    }
    let text: Vec<_> = all.iter().filter(|l| l.3 == 70).copied().collect();
    assert_eq!(text.len(), 10);
    assert_eq!(text[4], (1, 210, 225, 70, 10));
    assert_eq!(text[9], (2, 285, 299, 70, 30));
}

#[test]
fn a_float_shares_the_line_in_front_of_it_when_both_fit() {
    assert_eq!(
        lines(
            "<p>One two <span style=\"float:right;width:40px\">Side</span>\
             three four five six seven eight</p>"
        ),
        [(0, 7, 12, 150, 10), (0, 0, 23, 10, 10), (0, 23, 43, 10, 30),]
    );
    assert_eq!(
        lines(
            "<p>One two three four five <span style=\"float:right;width:120px\">Side note</span>\
             six seven eight nine</p>"
        ),
        [
            (0, 0, 23, 10, 10),
            (0, 23, 33, 70, 30),
            (0, 33, 37, 10, 30),
            (0, 37, 53, 10, 50),
        ]
    );
}

#[test]
fn floats_stack_beside_each_other_and_clear_separately() {
    assert_eq!(
        lines(
            "<div style=\"float:left;width:50px;height:30px\">a</div>\
             <div style=\"float:right;width:50px;height:50px\">b</div>\
             <p>x y z</p><p style=\"clear:left\">left</p><p style=\"clear:both\">both</p>"
        ),
        [
            (0, 0, 1, 10, 10),
            (0, 2, 3, 140, 10),
            (0, 4, 9, 60, 10),
            (0, 10, 14, 10, 40),
            (0, 15, 19, 10, 60),
        ]
    );
    assert_eq!(
        lines(
            "<div style=\"float:left;width:70px\">aa aa aa aa aa</div>\
             <div style=\"float:left;width:70px\">b</div>\
             <div style=\"float:left;width:70px\">c</div>\
             <p>text beside the floats runs around them all</p>"
        ),
        [
            (0, 0, 9, 10, 10),
            (0, 9, 14, 10, 30),
            (0, 15, 16, 80, 10),
            (0, 17, 18, 80, 30),
            (0, 19, 24, 150, 10),
            (0, 24, 29, 150, 30),
            (0, 29, 54, 10, 50),
            (0, 54, 62, 10, 70),
        ]
    );
}
