// SPDX-License-Identifier: MIT
//! A host lacking CJK characters must still see one glyph per Identity-H CID.
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfFallbackFont, PdfOpenOptions};
use std::fmt::Write as _;

fn page(codes: &str) -> Vec<u8> {
    let op = format!("BT /F 20 Tf 10 20 Td <{codes}> Tj ET");
    let font = "<< /Type /Font /Subtype /Type0 /BaseFont /Ryumin-Light-Identity-H /Encoding /Identity-H /DescendantFonts [ << /Type /Font /Subtype /CIDFontType0 /BaseFont /Ryumin-Light-Identity-H /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> /DW 1000 >> ] >>";
    let mut pdf = String::from("%PDF-1.7\n");
    let mut xref = String::from("xref\n0 5\n0000000000 65535 f \n");
    for (i,obj) in [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] /Resources << /Font << /F {font} >> >> /Contents 4 0 R >>"),
        format!("<< /Length {} >>\nstream\n{op}\nendstream",op.len()),
    ].iter().enumerate(){
        writeln!(xref,"{:010} 00000 n ",pdf.len()).unwrap();
        writeln!(pdf,"{} 0 obj\n{obj}\nendobj", i+1).unwrap();
    }
    let pos = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer << /Root 1 0 R /Size 5 >>\nstartxref\n{pos}\n%%EOF"
    )
    .unwrap();
    pdf.into_bytes()
}

fn document(codes: &str) -> PdfDocument {
    let host = PdfFallbackFont::open(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/fonts/primary.ttf"),
    )
    .unwrap();
    let options = PdfOpenOptions::default()
        .host_fonts_only()
        .with_fallback_fonts(&[host])
        .unwrap();
    PdfDocument::open_reader_memory(&page(codes), &options, None).unwrap()
}

#[test]
fn host_space_stays_blank_and_advances_to_the_missing_glyph() {
    let doc = document("00010376");
    let im = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    assert_eq!(doc.load_text(0, None).unwrap().as_str(), " \u{306d}");
    for x in 0..64 {
        let v = if (30..38).contains(&x) { 0 } else { 255 };
        assert_eq!(im.pixel_rgba(x, 35).unwrap()[0], v);
    }
}

#[test]
fn missing_japan1_characters_use_host_notdef_at_pdf_advances() {
    let doc = document("03740376");
    assert_eq!(doc.load_text(0, None).unwrap().as_str(), "にね");
    let im = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    // The host .notdef is an 8x16 box at 20 ppem. PDF DW=1000
    // places the second origin 20px away, not one host cell away.
    for y in 0..64 {
        for x in 0..64 {
            let ink = (30..46).contains(&y) && ((10..18).contains(&x) || (30..38).contains(&x));
            assert_eq!(
                im.pixel_rgba(x, y).unwrap()[0],
                if ink { 0 } else { 255 },
                "at {x},{y}"
            );
        }
    }
}
