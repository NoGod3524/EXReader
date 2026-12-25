// SPDX-License-Identifier: MIT
//! Text positioning with a substitute font.
use exreader_core::fixed::{FixedDocument, FixedText};
use exreader_pdf::{PdfDocument, PdfFallbackFont, PdfOpenOptions};
use std::fmt::Write as _;

fn extract(font: &str, operators: &str) -> FixedText {
    extract_with_map(font, operators, None)
}

fn extract_with_map(font: &str, operators: &str, mapping: Option<&str>) -> FixedText {
    let mut pdf = String::from("%PDF-1.7\n");
    let size = 5 + usize::from(mapping.is_some());
    let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n");
    let mut objects = vec![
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
    if let Some(cmap) = mapping {
        objects.push(format!(
            "<< /Length {} >>\nstream\n{cmap}\nendstream",
            cmap.len()
        ));
    }
    for (index, object) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let start = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer << /Root 1 0 R /Size {size} >>\nstartxref\n{start}\n%%EOF"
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
    let origins = text.regions();
    assert!((origins[1].quad[0] - origins[0].quad[0] - 12.).abs() < 1e-5);
}

#[test]
fn a_space_is_suppressed_only_when_overprinted_at_its_tab_stop() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
    for (x, mode, expected) in [(20.25, 0, "A"), (20.35, 0, " A"), (20.25, 1, " A")] {
        let text = extract(
            font,
            &format!("BT /F 10 Tf 1 0 0 1 20 30 Tm ( ) Tj {mode} Tr 1 0 0 1 {x} 30 Tm (A) Tj ET"),
        );
        assert_eq!(text.as_str(), expected);
        assert_eq!(text.regions().len(), expected.len());
    }
    assert_eq!(
        extract(font, "BT /F 10 Tf 20 30 Td (A ) Tj ET").as_str(),
        "A "
    );
}

#[test]
fn explicit_range_wins_over_type1_names_and_leaves_gaps() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+CMMI10 /Encoding << /Differences [65 /epsilon1 /epsilon1 /vector] >> /FirstChar 65 /LastChar 67 /Widths [500 500 500] /ToUnicode 5 0 R >>";
    let cmap = "begincmap 1 begincodespacerange <00> <ff> endcodespacerange 1 beginbfrange <41> <42> <0058> endbfrange endcmap";
    let text = extract_with_map(font, "BT /F 10 Tf 10 20 Td (ABC) Tj ET", Some(cmap));
    assert_eq!(text.as_str(), "XY\u{20d7}");
}
