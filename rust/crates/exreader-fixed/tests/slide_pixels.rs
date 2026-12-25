// SPDX-License-Identifier: MIT
//! Slide outline, coverage and positioning regressions.
use exreader_core::error::{Control, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_fixed::{PptDocument, PptxDocument};
use exreader_reflow::{FontInput, FontSet, PathSegment};
use std::cell::Cell;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
}

#[test]
fn slide_quadratics_use_signed_design_unit_midpoints() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../bindings/assets/NotoSans-Regular.ttf");
    let input = FontInput::from_vec(std::fs::read(path).unwrap(), 0);
    let font = FontSet::create(&[input]).unwrap();
    // Adjacent off-curve controls give +483.5 for the x of 'o' and
    // -186.5 for the y of 'J'. Both truncate toward zero in design units.
    for (ch, control, midpoint) in [
        ('o', [551., 136.], [483., 63.]),
        ('J', [-28., -190.], [-46., -186.]),
    ] {
        let (index, id) = font.map_fallback(u32::from(ch)).unwrap();
        let outline = font.glyph_design_outline(index, id).unwrap();
        assert_eq!(
            outline[1],
            PathSegment::quad_to(control[0], control[1], midpoint[0], midpoint[1])
        );
    }
}

#[test]
fn slide_shape_edges_use_fractional_spans_at_four_heights() {
    // Native RGBA output at the triangle's tip and the two curved edges.
    for (shape, x, y, expected) in [
        ("triangle", 143, 72, [255, 221, 170, 255]),
        ("triangle", 142, 73, [255, 247, 234, 255]),
        ("circle", 133, 72, [213, 247, 224, 255]),
        ("roundrect", 82, 72, [209, 220, 243, 255]),
    ] {
        let doc = PptxDocument::open_path(fixture(&format!("pptx-shapes/{shape}.pptx"))).unwrap();
        let tile = TileRect {
            x,
            y,
            width: 1,
            height: 1,
        };
        let image = doc
            .render_tile(0, 1., tile, &RenderOptions::default(), None)
            .unwrap();
        assert_eq!(image.pixels, expected, "{shape} at ({x}, {y})");
    }
}

#[test]
fn slide_canvas_honors_work_limits_and_cancellation_inside_a_shape() {
    fn check(doc: &impl FixedDocument) {
        let limited = RenderOptions {
            work_budget: 1,
            ..RenderOptions::default()
        };
        let tile = TileRect {
            x: 32,
            y: 32,
            width: 96,
            height: 96,
        };
        assert_eq!(
            doc.render(0, 1., &limited, None).unwrap_err().status,
            Status::Limit
        );
        assert_eq!(
            doc.render_tile(0, 1., tile, &limited, None)
                .unwrap_err()
                .status,
            Status::Limit
        );
        // A single stretched gradient spans many rows. Keep rendering past
        // the per-slide and per-shape checks, then cancel during rasterization.
        let polls = Cell::new(0);
        let cancel = || {
            polls.set(polls.get() + 1);
            polls.get() > 16
        };
        let control = Control::with_cancel(&cancel);
        let opts = RenderOptions::default();
        assert_eq!(
            doc.render(0, 1., &opts, Some(&control)).unwrap_err().status,
            Status::Cancelled
        );
        assert!(doc.render(0, 1., &opts, None).is_ok());
    }
    check(&PptDocument::open_path(fixture("ppt-fills/gradient.ppt")).unwrap());
    check(&PptxDocument::open_path(fixture("pptx-fills/gradient.pptx")).unwrap());
}

#[test]
fn texture_clip_consumes_mask_budget_independently_of_layers() {
    let doc = PptxDocument::open_path(fixture("pptx-fills/gradient.pptx")).unwrap();
    let limited = RenderOptions {
        mask_budget: 1,
        ..RenderOptions::default()
    };
    assert_eq!(
        doc.render(0, 1., &limited, None).unwrap_err().status,
        Status::Limit
    );
    let independent = RenderOptions {
        layer_budget: 1,
        ..RenderOptions::default()
    };
    assert!(doc.render(0, 1., &independent, None).is_ok());
}

#[test]
fn fractional_page_edge_intersects_the_texture_clip_on_full_and_tiled_renders() {
    let doc =
        PptxDocument::open_path(fixture("pptx-real/gradient-alpha/gradient-alpha.pptx")).unwrap();
    let opts = RenderOptions::default();
    // The scaled height is 742.5. The viewport and gradient each cover
    // half the last pixel, giving one quarter coverage over white paper.
    let full = doc.render(0, 1.375, &opts, None).unwrap();
    let tile = TileRect {
        x: 1255,
        y: 742,
        width: 1,
        height: 1,
    };
    let last = doc.render_tile(0, 1.375, tile, &opts, None).unwrap();
    let start = (tile.y * full.stride + tile.x * 4) as usize;
    assert_eq!(last.pixels, [235, 242, 246, 255]);
    assert_eq!(last.pixels, full.pixels[start..start + 4]);
}

fn check_repeated_lines(slide: &impl FixedDocument) {
    let opts = RenderOptions::default();
    let image = slide.render(0, 1., &opts, None).unwrap();
    let rows: Vec<_> = image
        .pixels
        .chunks_exact(image.stride as usize)
        .map(|row| {
            row.as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[..3].iter().any(|&ch| ch < 200))
        })
        .collect();
    let tops: Vec<_> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, &ink)| (ink && (i == 0 || !rows[i - 1])).then_some(i))
        .collect();
    assert!(tops.len() > 3);
    // The same run is repeated at unit leading. Pixel-fitted ascent and
    // descent give integral baseline advances with no cumulative drift.
    let pitch = tops[1] - tops[0];
    for pair in tops.windows(2) {
        assert_eq!(pair[1] - pair[0], pitch);
    }
    let tile = TileRect {
        x: 0,
        y: u32::try_from(tops[1] - 1).unwrap(),
        width: image.width,
        height: u32::try_from(pitch * 2).unwrap(),
    };
    let band = slide.render_tile(0, 1., tile, &opts, None).unwrap();
    let start = tile.y as usize * image.stride as usize;
    assert_eq!(band.pixels, image.pixels[start..start + band.pixels.len()]);
}

#[test]
fn presentation_line_height_does_not_accumulate_fractional_drift() {
    check_repeated_lines(&PptDocument::open_path(fixture("ppt-text/wrap.ppt")).unwrap());
    check_repeated_lines(&PptxDocument::open_path(fixture("pptx-text/wrap.pptx")).unwrap());
}

/// Append an unrelated second paragraph with the opposite font weight.
/// Selecting its face must not change the first paragraph's outline.
fn with_second_weight(data: &[u8], bold: bool) -> Vec<u8> {
    use std::io::{Cursor, Read, Write};
    use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
    let mut archive = ZipArchive::new(Cursor::new(data)).unwrap();
    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).unwrap();
        if file.name() != "ppt/slides/slide1.xml" {
            out.raw_copy_file(file).unwrap();
            continue;
        }
        let mut xml = String::new();
        file.read_to_string(&mut xml).unwrap();
        let para = format!(
            r#"<a:p><a:r><a:rPr sz="4800" b="{}"/><a:t>IIII</a:t></a:r></a:p>"#,
            u8::from(bold)
        );
        xml.insert_str(xml.find("</p:txBody>").unwrap(), &para);
        out.start_file(file.name(), SimpleFileOptions::default())
            .unwrap();
        out.write_all(xml.as_bytes()).unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[test]
fn additional_face_does_not_change_existing_ink() {
    for (file, second_bold) in [
        ("pptx-text/regular.pptx", true),
        ("pptx-text/bold.pptx", false),
    ] {
        let bytes = std::fs::read(fixture(file)).unwrap();
        let render = |data: &[u8]| {
            PptxDocument::open_memory(data)
                .unwrap()
                .render(0, 1., &RenderOptions::default(), None)
                .unwrap()
        };
        let original = render(&bytes);
        let combined = render(&with_second_weight(&bytes, second_bold));
        let end = original
            .pixels
            .chunks_exact(original.stride as usize)
            .rposition(|row| row.iter().any(|&v| v < 255))
            .unwrap()
            + 1;
        let offset = end * original.stride as usize;
        assert!(
            original.pixels[..offset] == combined.pixels[..offset],
            "{file}"
        );
        assert!(combined.pixels[offset..].iter().any(|&v| v < 255));
    }
}
