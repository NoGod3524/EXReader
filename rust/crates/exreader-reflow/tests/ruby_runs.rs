// SPDX-License-Identifier: MIT
//! Interlinear notes and adjacent plain text retain separate line ranges.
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
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>ABC<ruby>D<rt>EE</rt></ruby>FGH</p><p>JKL</p></body></html>"#,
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
fn text_on_either_side_of_a_ruby_has_a_shared_base_line() {
    let doc = sample();
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    // Coordinates measured with the public SDK, default ruby-position: over.
    for (size, lh, expected_height, offset) in [(24., 1.3, 34., 19.4), (36., 1.8, 64.8, 36.)] {
        for mode in ["horizontal-tb", "vertical-rl"] {
            let config = LayoutConfig {
                page: LayoutOptions {
                    width: 720.,
                    height: 1040.,
                    margin: 36.,
                    font_size: size,
                    line_height: lh,
                    paragraph_spacing: 10.,
                },
                user_css: Some(format!("html,body,p{{writing-mode:{mode}}}")),
                ..Default::default()
            };
            let all = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
            let mut pager = Pager::create(doc.clone(), Some(font.clone()), &config).unwrap();
            let page = pager.next(None).unwrap().unwrap();
            assert_eq!(page.lines().len(), 5, "{mode} {size}");
            assert_eq!(all.lines(), page.lines());
            assert_eq!(all.glyphs(), page.glyphs());
            let rows = page.lines();
            for (row, count) in rows.iter().zip([3, 1, 2, 3, 3]) {
                assert_eq!(row.glyph_count, count);
            }
            let vertical = mode == "vertical-rl";
            let axis = |row: &exreader_reflow::Line| {
                if vertical {
                    720. - row.x - row.width
                } else {
                    row.y
                }
            };
            for idx in [0, 1, 3] {
                assert!((axis(&rows[idx]) - 36. - offset).abs() < 0.001);
                let width = if vertical {
                    rows[idx].width
                } else {
                    rows[idx].height
                };
                assert!((width - expected_height).abs() < 0.001);
            }
            assert!((axis(&rows[2]) - 36.).abs() < 0.001);
            assert!(pager.next(None).unwrap().is_none());
        }
    }
}
