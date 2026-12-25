// SPDX-License-Identifier: MIT
//! Page-local font cache reuse must leave advances and face selection intact.
use exreader_core::bitmap::Bitmap;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfFallbackFont, PdfOpenOptions};
use std::fmt::Write as _;

fn paint(ops: &str, collection: bool) -> Bitmap {
    let mut pdf = String::from("%PDF-1.5\n");
    let mut xref = String::from("xref\n0 7\n0000000000 65535 f \n");
    let font = |name: &str| {
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /{name} /Encoding /WinAnsiEncoding /FirstChar 65 /LastChar 65 /Widths [500] >>"
        )
    };
    for (i,obj) in [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 80 40] /Resources << /Font << /F 5 0 R /H 6 0 R >> >> /Contents 4 0 R >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{ops}\nendstream",ops.len()),
        font("EXRTestPrimary"),font("EXRTestFallback"),
    ].iter().enumerate(){
        writeln!(xref,"{:010} 00000 n ",pdf.len()).unwrap();
        writeln!(pdf,"{} 0 obj\n{obj}\nendobj",i+1).unwrap();
    }
    let start = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer\n<< /Root 1 0 R /Size 7 >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    let faces = if collection {
        let data = include_bytes!("../../../../tests/fixtures/fonts/collection.ttc");
        [
            PdfFallbackFont::from_bytes(data.as_slice(), 0),
            PdfFallbackFont::from_bytes(data.as_slice(), 1),
        ]
    } else {
        [
            PdfFallbackFont::from_bytes(
                include_bytes!("../../../../tests/fixtures/fonts/primary.ttf").as_slice(),
                0,
            ),
            PdfFallbackFont::from_bytes(
                include_bytes!("../../../../tests/fixtures/fonts/fallback.ttf").as_slice(),
                0,
            ),
        ]
    };
    let options = PdfOpenOptions::default()
        .host_fonts_only()
        .with_fallback_fonts(&faces)
        .unwrap();
    let doc = PdfDocument::open_reader_memory(pdf.as_bytes(), &options, None).unwrap();
    doc.render(0, 1., &RenderOptions::default(), None).unwrap()
}

#[test]
fn repeated_operators_preserve_pen_and_face_size() {
    let split = paint(
        "BT /F 20 Tf 5 10 Td (A) Tj (A) Tj (A) Tj /F 10 Tf (A) Tj (A) Tj ET",
        false,
    );
    let runs = paint("BT /F 20 Tf 5 10 Td (AAA) Tj /F 10 Tf (AA) Tj ET", false);
    assert_eq!(split.pixels, runs.pixels);
    assert_eq!(split.pixel_rgba(8, 22), Some([0, 0, 0, 255]));
    assert_eq!(split.pixel_rgba(38, 22), Some([255; 4]));
}

#[test]
fn changing_face_and_restoring_it_preserves_both_outlines() {
    let ops = "BT /F 20 Tf 5 10 Td (A) Tj /H 20 Tf (A) Tj /F 20 Tf (A) Tj ET";
    let single = paint(ops, false);
    let ttc = paint(ops, true);
    assert_eq!(single.pixels, ttc.pixels);
    for x in [8, 18, 28] {
        assert_eq!(ttc.pixel_rgba(x, 22), Some([0, 0, 0, 255]));
    }
    assert_eq!(ttc.pixel_rgba(8, 12), Some([255; 4]));
    assert_eq!(ttc.pixel_rgba(18, 12), Some([0, 0, 0, 255]));
    assert_eq!(ttc.pixel_rgba(28, 12), Some([255; 4]));
}
