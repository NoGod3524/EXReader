// SPDX-License-Identifier: MIT
//! Slide line metrics must be independent of which sub-rectangle is painted.
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_fixed::{PptDocument, PptxDocument};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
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
