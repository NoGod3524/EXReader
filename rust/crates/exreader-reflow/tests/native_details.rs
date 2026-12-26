// SPDX-License-Identifier: MIT
//! Positions and flags measured with `exr_layout_create_ex` of the C SDK.
use exreader_core::document::Document;
use exreader_core::error::Format;
use exreader_reflow::{
    BOUNDARY_LINE, BoxKind, FontSet, GLYPH_SHAPED, Glyph, Layout, LayoutConfig, LayoutOptions,
    render_page_color,
};
use std::{
    io::{Cursor, Write},
    path::Path,
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn font(path: &str) -> Arc<FontSet> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    Arc::new(FontSet::open(root.join(path)).unwrap())
}

fn sans() -> Arc<FontSet> {
    font("bindings/assets/NotoSans-Regular.ttf")
}

fn epub(body: &str) -> Document {
    let xhtml = format!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>t</title><link rel="stylesheet" href="s.css"/></head><body>{body}</body></html>"#
    );
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="p.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "p.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="i"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="i">x</dc:identifier><dc:title>t</dc:title><dc:language>en</dc:language></metadata><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/><item id="s" href="s.css" media-type="text/css"/></manifest><spine><itemref idref="c"/></spine></package>"#,
        ),
        ("c.xhtml", xhtml.as_str()),
        ("s.css", "p{margin:0}"),
    ] {
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        book.start_file(name, options).unwrap();
        book.write_all(text.as_bytes()).unwrap();
    }
    let data = book.finish().unwrap().into_inner();
    exreader_formats::open_memory(Format::Epub, &data).unwrap()
}

fn layout(doc: &Document, font: Arc<FontSet>, page: [f32; 5]) -> Layout {
    let [width, height, margin, font_size, line_height] = page;
    let config = LayoutConfig {
        page: LayoutOptions {
            width,
            height,
            margin,
            font_size,
            line_height,
            ..LayoutOptions::default()
        },
        ..LayoutConfig::default()
    };
    Layout::create_ex(doc, Some(font), &config, None).unwrap()
}

fn scalar(layout: &Layout, codepoint: char) -> Glyph {
    let mut glyphs = layout.glyphs().iter();
    *glyphs
        .find(|g| g.codepoint == u32::from(codepoint))
        .unwrap()
}

const PAGE: [f32; 5] = [600., 800., 40., 18., 1.5];

#[test]
fn aligned_picture_widens_its_column_by_the_free_width() {
    let doc = epub(
        r#"<div style="text-align:right"><table style="width:100%"><tr><td><img src="no.png" style="width:60px"/></td><td>A A</td></tr></table></div>"#,
    );
    let font = font("tests/fixtures/fonts/primary.ttf");
    let layout = layout(&doc, font, [300., 200., 20., 14., 1.5]);
    let of = |image| {
        let boxes = layout.boxes().iter();
        boxes.filter(move |b| (b.kind == BoxKind::Image) == image)
    };
    let cells: Vec<_> = of(false).map(|b| (b.x, b.width)).collect();
    assert_eq!(cells, [(20., 253.183_52), (273.183_53, 6.816_482_5)]);
    assert!(of(true).map(|b| b.x).eq([213.183_52]));
    // The narrow cell breaks its line between both letters.
    assert_eq!(layout.lines().len(), 2);
}

#[test]
fn undecodable_picture_keeps_its_resource() {
    let font = sans();
    for (source, known) in [("s.css", true), ("no.png", false)] {
        let doc = epub(&format!(r#"<div><img src="{source}"/></div>"#));
        let layout = layout(&doc, font.clone(), PAGE);
        let image = &layout.boxes()[0];
        assert_eq!((image.width, image.height), (160., 80.));
        let resource = doc.resources().get(image.resource);
        assert_eq!(resource.map(|r| r.path.as_str()), known.then_some(source));
        assert!(layout.image(image.resource).is_none());
    }
}

#[test]
fn soft_hyphen_without_hyphenation_is_no_break_opportunity() {
    let font = sans();
    for (style, breaks) in [("manual", true), ("none", false)] {
        let doc = epub(&format!(r#"<p style="hyphens:{style}">AA&#xad;BA</p>"#));
        let layout = layout(&doc, font.clone(), PAGE);
        let next = scalar(&layout, 'B');
        assert_eq!(next.boundaries & u32::from(BOUNDARY_LINE) != 0, breaks);
    }
}

#[test]
fn tab_is_four_unshaped_spaces() {
    let doc = exreader_formats::open_memory(Format::Txt, b"A\tA").unwrap();
    let layout = layout(&doc, sans(), PAGE);
    let tab = scalar(&layout, '\t');
    assert_eq!((tab.glyph, tab.advance), (3, 20.));
    assert_eq!(tab.flags & GLYPH_SHAPED, 0);
    assert_eq!(scalar(&layout, 'A').flags & GLYPH_SHAPED, GLYPH_SHAPED);
}

#[test]
fn bitmap_face_takes_the_line_metrics_of_its_strike() {
    let book = include_bytes!("../../../../tests/fixtures/cbdt-fonts.epub");
    let doc = exreader_formats::open_memory(Format::Epub, book).unwrap();
    let layout = layout(&doc, sans(), PAGE);
    let baselines: Vec<_> = layout.glyphs().iter().map(|g| g.baseline).collect();
    assert_eq!(baselines, [120., 230.]);
}

#[test]
fn missing_glyph_box_is_fitted_like_other_outlines() {
    let doc = epub("<p>&#x2603;</p>");
    let font = font("tests/fixtures/fonts/primary.ttf");
    // Darkness of the page of `exr_render_page_color`.
    for (size, expected) in [(13., 13769_u32), (14.4, 16926), (18., 26417), (21.6, 38021)] {
        let layout = layout(&doc, font.clone(), [300., 200., 20., size, 1.5]);
        let page = render_page_color(&layout, Some(&font), 0).unwrap();
        let pixels = page.pixels.as_chunks::<4>().0.iter();
        let ink: u32 = pixels.map(|p| u32::from(255 - p[0])).sum();
        assert_eq!(ink, expected, "{size}");
    }
}
