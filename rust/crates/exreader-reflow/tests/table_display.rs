// SPDX-License-Identifier: MIT
//! Table markup with a block display override follows normal flow.
use exreader_core::error::Format;
use exreader_reflow::{BoxKind, FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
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
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><table><tbody><tr><td><p>A</p></td><td><p>B</p></td></tr><tr><td><p>C</p></td><td><p>D</p></td></tr></tbody></table></body></html>"#,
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
fn table_element_uses_the_cascaded_display_mode() {
    let doc = sample();
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    // The SDK assigns each cell its own block only when the table was
    // restyled. Switching back to display:table must restore column sizing.
    for (css, expected) in [
        ("", [(36., 36.), (51., 36.), (36., 80.), (51., 80.)]),
        (
            "table{display:block}",
            [(36., 36.), (36., 80.), (36., 124.), (36., 168.)],
        ),
        (
            "table{display:block}tbody{margin-top:12px;border-top:1px solid red;padding:2px}",
            [(36., 36.), (36., 80.), (36., 124.), (36., 168.)],
        ),
        (
            "table{display:block}tbody{display:block;margin-top:12px;border-top:1px solid red;padding:2px}",
            [(38., 51.), (38., 95.), (38., 139.), (38., 183.)],
        ),
        (
            "table{display:block}td{padding:6px 12px}p{margin:24px 0}",
            [(48., 66.), (48., 160.), (48., 254.), (48., 348.)],
        ),
        (
            "table{display:block}td{padding:6px 12px}p{margin:24px 0}table{display:table}",
            [(48., 66.), (87., 66.), (48., 160.), (87., 160.)],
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
            user_css: Some(css.into()),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &cfg).unwrap();
        let page = pager.next(None).unwrap().unwrap();
        assert_eq!(layout.lines(), page.lines());
        for boxes in [layout.boxes(), page.boxes()] {
            assert_eq!(
                boxes.iter().filter(|b| b.kind == BoxKind::Cell).count(),
                4,
                "{css}"
            );
        }
        assert_eq!(layout.lines().len(), 4);
        for (row, (x, y)) in layout.lines().iter().zip(expected) {
            assert!(
                (row.x - x).abs() < 0.001 && (row.y - y).abs() < 0.001,
                "{css} ({},{})",
                row.x,
                row.y
            );
        }
    }
}

#[test]
fn sdk_border_widths_require_lengths_and_keep_prior_declarations() {
    use exreader_core::text::Direction;
    use exreader_reflow::{CssDisplay, StyleSheet};
    let doc = sample();
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    for (decl, x, standalone_width) in [
        ("border:solid thin gray", 40.8, 1.),
        ("border:solid medium gray", 40.8, 2.),
        ("border:solid thick gray", 40.8, 4.),
        ("border:solid 1px gray", 41.8, 1.),
        ("border:solid gray", 43.8, 2.),
        ("border-width:thin;border-style:solid", 43.8, 1.),
        ("border:solid 3px black;border:solid thin gray", 43.8, 1.),
    ] {
        let css = format!("table{{border-collapse:collapse}}td{{padding:0.2em;{decl}}}");
        let sheet =
            StyleSheet::compute(&doc, 24., 1.3, 10., Direction::Auto, true, Some(&css), None)
                .unwrap();
        let cell = (0..doc.nodes().len())
            .map(|i| sheet.get(i))
            .find(|s| s.display == CssDisplay::TableCell)
            .unwrap();
        assert!(
            (cell.borders[0].width - standalone_width).abs() < 0.001,
            "{decl}"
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
            user_css: Some(css),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let first = &layout.lines()[0];
        assert!(
            (first.x - x).abs() < 0.001 && (first.y - x).abs() < 0.001,
            "{decl} {},{}",
            first.x,
            first.y
        );
    }
}
