// SPDX-License-Identifier: MIT

//! In-memory PPTX fill regressions. Each slide has a single 6 pt square.

use std::cell::Cell;
use std::io::{Cursor, Write};

use exreader_core::error::{Control, Result, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_fixed::{PptxDocument, PresentationSink};
use exreader_reflow::graphics::{DrawStyle, ImageLayer, PathSegment};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const IMAGE: &str = r#"<a:blipFill><a:blip r:embed="pic"/></a:blipFill>"#;

fn deck(fill: &str) -> Vec<u8> {
    let slide = format!(
        r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:s="http://purl.oclc.org/ooxml/officeDocument/relationships" xmlns:x="urn:test">
          <p:cSld><p:spTree><p:sp><p:spPr>
            <a:xfrm><a:off x="12700" y="12700"/><a:ext cx="76200" cy="76200"/></a:xfrm>
            {fill}
          </p:spPr></p:sp></p:spTree></p:cSld>
        </p:sld>"#
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut add = |path: &str, bytes: &[u8]| {
        zip.start_file(path, options).expect("start part");
        zip.write_all(bytes).expect("write part");
    };
    add(
        "[Content_Types].xml",
        br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
            <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
        </Types>"#,
    );
    add(
        "ppt/presentation.xml",
        br#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
            <p:sldIdLst><p:sldId id="256" r:id="one"/></p:sldIdLst><p:sldSz cx="101600" cy="101600"/>
        </p:presentation>"#,
    );
    add(
        "ppt/_rels/presentation.xml.rels",
        br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="one" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
        </Relationships>"#,
    );
    add("ppt/slides/slide1.xml", slide.as_bytes());
    add(
        "ppt/slides/_rels/slide1.xml.rels",
        br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="pic" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/green.bmp"/>
        </Relationships>"#,
    );
    add(
        "ppt/theme/theme1.xml",
        br#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
            <a:themeElements><a:clrScheme name="Test"/></a:themeElements>
        </a:theme>"#,
    );

    // A 1 × 1 green, 24-bit BMP with a four-byte padded row.
    let mut bmp = [0u8; 58];
    bmp[..2].copy_from_slice(b"BM");
    bmp[2] = 58;
    bmp[10] = 54;
    bmp[14] = 40;
    bmp[18] = 1;
    bmp[22] = 1;
    bmp[26] = 1;
    bmp[28] = 24;
    bmp[34] = 4;
    bmp[55] = 255;
    add("ppt/media/green.bmp", &bmp);
    zip.finish().expect("finish PPTX").into_inner()
}

fn center(doc: &PptxDocument) -> [u8; 4] {
    let bitmap = doc
        .render(0, 1.0, &RenderOptions::default(), None)
        .expect("render");
    let at = (4 * bitmap.stride + 4 * bitmap.channels) as usize;
    bitmap.pixels[at..at + 4].try_into().expect("RGBA pixel")
}

#[test]
fn signed_luminance_offset_darkens_fill_and_negative_factors_are_ignored() {
    let red = |ops: &str| {
        let fill =
            format!(r#"<a:solidFill><a:srgbClr val="FF0000">{ops}</a:srgbClr></a:solidFill>"#);
        PptxDocument::open_memory(&deck(&fill)).expect("open color slide")
    };
    let dark = red(r#"<a:lumOff val="-25000"/>"#);
    assert_eq!(center(&dark), [128, 0, 0, 255]);
    assert_eq!(dark.warnings(), None);
    let invalid = red(r#"<a:lumMod val="-1"/><a:tint val="-1"/><a:shade val="-1"/>"#);
    assert_eq!(center(&invalid), [255, 0, 0, 255]);
    assert!(
        invalid
            .warnings()
            .unwrap_or_default()
            .contains("invalid color=3")
    );
}

#[test]
fn image_embed_uses_only_office_relationship_namespaces() {
    let open = |attrs: &str| {
        let fill = format!("<a:blipFill><a:blip {attrs}/></a:blipFill>");
        PptxDocument::open_memory(&deck(&fill)).expect("open image slide")
    };
    for attrs in [
        r#"r:embed="pic""#,
        r#"s:embed="pic""#,
        r#"x:embed="other" r:embed="pic""#,
    ] {
        let doc = open(attrs);
        assert_eq!(center(&doc), [0, 255, 0, 255], "{attrs}");
        assert_eq!(doc.warnings(), None);
    }
    for attrs in [r#"embed="pic""#, r#"x:embed="pic""#] {
        let doc = open(attrs);
        assert_eq!(center(&doc), [204, 204, 204, 255], "{attrs}");
        assert!(doc.warnings().unwrap_or_default().contains("invalid image"));
    }
}

#[test]
fn bad_image_crc_uses_gray_fallback_but_bad_slide_crc_fails() {
    let bytes = deck(IMAGE);
    let media = {
        let mut zip = ZipArchive::new(Cursor::new(&bytes)).expect("archive");
        let member = zip.by_name("ppt/media/green.bmp").expect("image");
        member.data_start().expect("offset") as usize
    };
    let mut damaged = bytes.clone();
    // The BMP still decodes, but its green channel no longer matches the ZIP CRC.
    damaged[media + 55] = 0;
    let doc = PptxDocument::open_memory(&damaged).expect("open with fallback");
    assert_eq!(center(&doc), [204, 204, 204, 255]);
    assert!(doc.warnings().unwrap_or_default().contains("invalid image"));

    let mut damaged = bytes;
    let tag = br#"x="12700""#;
    let offset = damaged
        .windows(tag.len())
        .position(|w| w == tag)
        .expect("shape offset");
    damaged[offset + 3] = b'2';
    let err = PptxDocument::open_memory(&damaged)
        .err()
        .expect("bad XML CRC");
    assert_eq!(err.status, Status::Format);
}

struct TileSink<'a> {
    cancelled: &'a Cell<bool>,
    events: Vec<&'static str>,
}

impl PresentationSink for TileSink<'_> {
    fn save(&mut self) -> Result<()> {
        self.events.push("save");
        Ok(())
    }

    fn restore(&mut self) -> Result<()> {
        self.events.push("restore");
        Ok(())
    }

    fn clip(&mut self, _: &[PathSegment], _: [f64; 6]) -> Result<()> {
        self.events.push("clip");
        Ok(())
    }

    fn draw_path(&mut self, _: &[PathSegment], _: [f64; 6], _: &DrawStyle) -> Result<()> {
        self.events.push("path");
        Ok(())
    }

    fn image(&mut self, layer: &ImageLayer, _: [f64; 6], _: f64) -> Result<()> {
        assert!(!layer.interpolate);
        self.events.push("image");
        self.cancelled.set(true);
        Ok(())
    }
}

#[test]
fn cancellation_after_first_image_tile_restores_clip() {
    let fill = r#"<a:blipFill><a:blip r:embed="pic"/><a:tile/></a:blipFill>"#;
    let doc = PptxDocument::open_memory(&deck(fill)).expect("open tiled slide");
    let cancelled = Cell::new(false);
    let is_cancelled = || cancelled.get();
    let control = Control::with_cancel(&is_cancelled);
    let mut sink = TileSink {
        cancelled: &cancelled,
        events: Vec::new(),
    };
    let err = doc
        .draw(0, [1., 0., 0., 1., 0., 0.], &mut sink, Some(&control))
        .expect_err("cancel drawing");
    assert_eq!(err.status, Status::Cancelled);
    assert_eq!(sink.events, ["save", "clip", "image", "restore"]);
}
