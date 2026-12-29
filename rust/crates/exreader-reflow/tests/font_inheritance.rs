// SPDX-License-Identifier: MIT
//! Explicit inheritance of a book font through a CSS reset.
use exreader_core::error::Format;
use exreader_reflow::{
    FontSet, GLYPH_BOLD, GLYPH_ITALIC, Layout, LayoutConfig, LayoutOptions, Pager,
};
use std::{
    fmt::Write as _,
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn sample(font: &[u8]) -> Arc<exreader_core::document::Document> {
    let use_woff = font.starts_with(b"wOFF");
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "a.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><item id="ft" href="t.ttf" media-type="font/ttf"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        (
            "a.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style>@font-face{font-family:Test;src:url(t.ttf)}</style></head><body><p>A</p></body></html>"#,
        ),
    ] {
        book.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        if use_woff {
            let resource = text
                .replace("t.ttf", "t.woff")
                .replace("font/ttf", "font/woff");
            book.write_all(resource.as_bytes()).unwrap();
        } else {
            book.write_all(text.as_bytes()).unwrap();
        }
    }
    book.start_file(
        if use_woff { "t.woff" } else { "t.ttf" },
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    book.write_all(font).unwrap();
    let data = book.finish().unwrap().into_inner();
    Arc::new(exreader_formats::open_memory(Format::Epub, &data).unwrap())
}

#[test]
fn inherited_fonts_select_the_parent_book_face_and_metrics() {
    let font_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../bindings/assets/NotoSans-Regular.ttf");
    let doc = sample(&std::fs::read(&font_path).unwrap());
    let font = Arc::new(FontSet::open(font_path).unwrap());
    for (rule, face) in [
        ("", 1),
        ("font-family:inherit", 1),
        ("font-style:inherit;font-weight:inherit", 1),
        ("font-size:inherit;line-height:inherit", 1),
        ("font-family:\"inherit\"", 0),
        (
            "font-family:Serif;font-family:inherit;font-size:10px;font-size:inherit;font-weight:inherit;font-style:inherit;line-height:1;line-height:inherit",
            1,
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
            user_css: Some(format!(
                "body{{font-family:Test;font-size:21px;font-weight:bold;font-style:italic;line-height:40px}}p{{{rule}}}"
            )),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &cfg).unwrap();
        let page = pager.next(None).unwrap().unwrap();
        assert_eq!(page.glyphs(), layout.glyphs());
        let g = &layout.glyphs()[0];
        assert_eq!(g.font_index, face, "{rule}");
        assert_eq!(
            g.flags & (GLYPH_BOLD | GLYPH_ITALIC),
            GLYPH_BOLD | GLYPH_ITALIC,
            "{rule}"
        );
        assert!((g.size - 21.).abs() < 0.001, "{rule}");
        assert!((layout.lines()[0].height - 40.).abs() < 0.001, "{rule}");
    }
}

fn uncompressed_woff(sfnt: &[u8]) -> Vec<u8> {
    let count = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
    let mut out = vec![0; 44 + 20 * count];
    out[..4].copy_from_slice(b"wOFF");
    out[4..8].copy_from_slice(&sfnt[..4]);
    out[12..14].copy_from_slice(&sfnt[4..6]);
    let mut decoded = 12 + 16 * count;
    for (index, entry) in sfnt[12..]
        .as_chunks::<16>()
        .0
        .iter()
        .take(count)
        .enumerate()
    {
        let at = 44 + 20 * index;
        let dst = u32::try_from(out.len()).unwrap();
        let src = u32::from_be_bytes(entry[8..12].try_into().unwrap()) as usize;
        let len = u32::from_be_bytes(entry[12..16].try_into().unwrap()) as usize;
        out[at..at + 4].copy_from_slice(&entry[..4]);
        out[at + 4..at + 8].copy_from_slice(&dst.to_be_bytes());
        out[at + 8..at + 12].copy_from_slice(&entry[12..]);
        out[at + 12..at + 16].copy_from_slice(&entry[12..]);
        out[at + 16..at + 20].copy_from_slice(&entry[4..8]);
        out.extend_from_slice(&sfnt[src..src + len]);
        out.resize(out.len().next_multiple_of(4), 0);
        decoded += len.next_multiple_of(4);
    }
    let bytes = u32::try_from(out.len()).unwrap();
    out[8..12].copy_from_slice(&bytes.to_be_bytes());
    out[16..20].copy_from_slice(&u32::try_from(decoded).unwrap().to_be_bytes());
    out
}

#[test]
fn book_woff_uses_the_same_face_as_sfnt_and_ignores_invalid_sources() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../bindings/assets/NotoSans-Regular.ttf");
    let sfnt = std::fs::read(&path).unwrap();
    let font = Arc::new(FontSet::open(path).unwrap());
    let cfg = LayoutConfig {
        user_css: Some("body{font-family:Test}".to_owned()),
        ..LayoutConfig::default()
    };
    let make =
        |bytes: &[u8]| Layout::create_ex(&sample(bytes), Some(font.clone()), &cfg, None).unwrap();
    let raw = make(&sfnt);
    let mut woff = uncompressed_woff(&sfnt);
    let normalized = make(&woff);
    assert_eq!(normalized.glyphs()[0].font_index, 1);
    assert_eq!(normalized.glyphs(), raw.glyphs());
    woff[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(make(&woff).glyphs()[0].font_index, 0);
    assert_eq!(make(b"wOFFbad").glyphs()[0].font_index, 0);
}

#[test]
fn a_sheet_of_many_chapters_loads_its_face_only_where_it_is_used() {
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts");
    let face = std::fs::read(fixtures.join("primary.ttf")).unwrap();
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, data: &[u8]| {
        book.start_file(name, SimpleFileOptions::default()).unwrap();
        book.write_all(data).unwrap();
    };
    add("mimetype", b"application/epub+zip");
    add(
        "META-INF/container.xml",
        br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
    );
    let mut items = String::from(
        r#"<item id="s" href="s.css" media-type="text/css"/><item id="f" href="t.ttf" media-type="font/ttf"/>"#,
    );
    let mut spine = String::new();
    for i in 0..40 {
        write!(
            items,
            r#"<item id="c{i}" href="c{i}.xhtml" media-type="application/xhtml+xml"/>"#
        )
        .unwrap();
        write!(spine, r#"<itemref idref="c{i}"/>"#).unwrap();
        let class = if i == 39 { r#" class="t""# } else { "" };
        let page = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="s.css"/></head><body><p{class}>A</p></body></html>"#
        );
        add(&format!("c{i}.xhtml"), page.as_bytes());
    }
    let package = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest>{items}</manifest><spine>{spine}</spine></package>"#
    );
    add("a.opf", package.as_bytes());
    add(
        "s.css",
        b"@font-face{font-family:Test;src:url(t.ttf)}.t{font-family:Test}",
    );
    add("t.ttf", &face);
    let data = book.finish().unwrap().into_inner();
    let doc = Arc::new(exreader_formats::open_memory(Format::Epub, &data).unwrap());
    // One face for every chapter would exceed the limit of 32.
    let font = Arc::new(FontSet::open(fixtures.join("fallback.ttf")).unwrap());
    let config = LayoutConfig::default();
    let layout = Layout::create_ex(&doc, Some(font), &config, None).unwrap();
    let last = layout.glyphs().last().unwrap();
    assert_eq!(last.font_index, 1);
}
