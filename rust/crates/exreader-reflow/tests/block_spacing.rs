// SPDX-License-Identifier: MIT
//! Percentage spacing is resolved after cascading, using the current containing box.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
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
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><div><p>ABC</p><p>XYZ</p></div></body></html>"#,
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
fn percentage_spacing_uses_the_containing_block() {
    let doc = sample();
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    // Reference line positions from the C API at 720 pixels including margins.
    for (css, x, top, second) in [
        (
            "body{margin-left:10%;margin-right:5%}div{margin:5% 10%}p{margin:2% 15%}",
            221.976,
            72.353,
            123.978,
        ),
        (
            "body{margin:0 10%}p{margin:5% 10%;margin-left:24px}",
            124.80,
            61.92,
            147.76,
        ),
        (
            "body{margin:10%;margin-left:auto}p{margin:5% 10%;margin-top:0}",
            94.32,
            100.80,
            163.96,
        ),
        (
            "body{margin:0 10%}div{margin:5%;padding:2%}p{margin:1em 2em}",
            185.088,
            96.288,
            178.288,
        ),
    ] {
        let config = LayoutConfig {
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
        let all = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &config).unwrap();
        let page = pager.next(None).unwrap().unwrap();
        assert_eq!(page.lines().len(), 2, "{css}");
        assert_eq!(all.lines(), page.lines());
        for (row, y) in all.lines().iter().zip([top, second]) {
            assert!((row.x - x).abs() < 0.001, "{css}: {}", row.x);
            assert!((row.y - y).abs() < 0.001, "{css}: {}", row.y);
        }
    }
}

#[test]
fn unsupported_font_sizes_do_not_override_the_cascade() {
    let doc = sample();
    for (rule, size) in [
        ("p{font-size:small}", 30.),
        ("p{font-size:medium}", 30.),
        ("p{font-size:larger}", 30.),
        ("p{font-size:18px;font-size:small}", 18.),
        ("div p{font-size:small!important}p{font-size:18px}", 18.),
        ("p{font-size:85%}", 25.5),
        ("p{font-size:1.25em}", 37.5),
        ("p{font-size:24px}", 24.),
    ] {
        let config = LayoutConfig {
            user_css: Some(format!("body{{font-size:30px}}p{{line-height:2}}{rule}")),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, None, &config, None).unwrap();
        assert_eq!(layout.lines().len(), 2);
        for row in layout.lines() {
            assert!(
                (row.height - size * 2.).abs() < 0.001,
                "{rule} {}",
                row.height
            );
        }
    }
}

#[test]
fn media_blocks_are_checked_without_changing_the_sdk_layout() {
    use exreader_core::error::Status;
    use exreader_reflow::css::StyleSheet;
    let doc = sample();
    for (css, offset) in [
        ("@media screen{p{margin-left:12px}}", 0.),
        ("@media print{p{margin-left:12px}}", 0.),
        ("@media all{body{margin-left:12px}p{margin-left:24px}}", 0.),
        (
            "p{margin-left:10px}@media screen{@media print{p{margin-left:12px}}}p{margin-right:40px}",
            10.,
        ),
        (
            "body{margin-left:5px}@media screen{div{margin-left:33px}}p{margin-left:10px}",
            15.,
        ),
        ("p{margin-left:12px}", 12.),
    ] {
        let cfg = LayoutConfig {
            user_css: Some(css.into()),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, None, &cfg, None).unwrap();
        assert!(
            (layout.lines()[0].x - cfg.page.margin - offset).abs() < 0.001,
            "{css}"
        );
        let mut pager = Pager::create(doc.clone(), None, &cfg).unwrap();
        assert_eq!(pager.next(None).unwrap().unwrap().lines(), layout.lines());
    }
    let cfg = LayoutConfig::default();
    let standalone =
        |css: &str| StyleSheet::compute(&doc, 24., 1.3, 10., cfg.direction, true, Some(css), None);
    let sheet = standalone("@media screen{p{margin-left:12px}}").unwrap();
    assert!(
        sheet
            .styles
            .iter()
            .any(|st| (st.margin[3] - 12.).abs() < 0.001)
    );
    let deep = format!(
        "{}p{{margin:1px}}{}",
        "@media screen{".repeat(64),
        "}".repeat(64)
    );
    assert_eq!(standalone(&deep).unwrap_err().status, Status::Limit);
    let cfg = LayoutConfig {
        user_css: Some(deep),
        ..LayoutConfig::default()
    };
    assert_eq!(
        Layout::create_ex(&doc, None, &cfg, None)
            .unwrap_err()
            .status,
        Status::Limit
    );
}
