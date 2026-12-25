// SPDX-License-Identifier: MIT
//! Text positioning with a substitute font.
use exreader_core::fixed::{FixedDocument, FixedText};
use exreader_pdf::{PdfDocument, PdfFallbackFont, PdfOpenOptions};
use std::fmt::Write as _;

fn extract(font: &str, operators: &str) -> FixedText {
    let mut pdf = String::from("%PDF-1.7\n");
    let mut xref = String::from("xref\n0 5\n0000000000 65535 f \n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F {font} >> >> /Contents 4 0 R >>"
        ),
        format!(
            "<< /Length {} >>\nstream\n{operators}\nendstream",
            operators.len()
        ),
    ];
    for (index, object) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let start = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer << /Root 1 0 R /Size 5 >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    let host = PdfFallbackFont::open(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/fonts/primary.ttf"),
    )
    .unwrap();
    let options = PdfOpenOptions::default()
        .host_fonts_only()
        .with_fallback_fonts(&[host])
        .unwrap();
    PdfDocument::open_memory(pdf.as_bytes(), &options, None)
        .unwrap()
        .load_text(0, None)
        .unwrap()
}

#[test]
fn replacement_ink_does_not_change_logical_width_or_word_boundary() {
    let font = "<< /Type /Font /Subtype /TrueType /BaseFont /BookmanOldStyle-Bold /Encoding /WinAnsiEncoding /FirstChar 65 /LastChar 66 /Widths [850 700] >>";
    for (adjustment, expected) in [(101, "AB"), (103, "A B")] {
        let text = extract(
            font,
            &format!(
                "q 2 0 0 3 10 20 cm BT /F 20 Tf 50 Tz 1 0 0 1 15 25 Tm [(A) -{adjustment} (B)] TJ ET Q"
            ),
        );
        assert_eq!(text.as_str(), expected);
        let quad = text.regions()[0].quad;
        assert!((quad[2] - quad[0] - 17.).abs() < 1e-6);
    }
}

#[test]
fn tex_math_names_retain_the_variant_and_combining_mark() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+CMMI10 /Encoding << /Differences [65 /epsilon1 /vector] >> /FirstChar 65 /LastChar 66 /Widths [500 500] >>";
    let text = extract(font, "BT /F 10 Tf 10 20 Td (AB) Tj ET");
    assert_eq!(text.as_str(), "ϵ\u{20d7}");
}

#[test]
fn missing_japan1_font_preserves_two_byte_cids() {
    let font = "<< /Type /Font /Subtype /Type0 /BaseFont /Ryumin-Light-Identity-H /Encoding /Identity-H /DescendantFonts [ << /Type /Font /Subtype /CIDFontType0 /BaseFont /Ryumin-Light /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> /DW 1000 >> ] >>";
    let text = extract(font, "BT /F 12 Tf 40 50 Td <03750376> Tj ET");
    assert_eq!(text.as_str(), "ぬね");
    assert_eq!(text.regions().len(), 2);
}
