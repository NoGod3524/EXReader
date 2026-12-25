// SPDX-License-Identifier: MIT
//! Selection geometry independent of the host's fallback font.
use exreader_core::fixed::{FixedDocument, FixedText};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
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
    PdfDocument::open_memory(pdf.as_bytes(), &PdfOpenOptions::default(), None)
        .unwrap()
        .load_text(0, None)
        .unwrap()
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
}

fn with_descriptor(descriptor: &str) -> FixedText {
    extract(
        &format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FontDescriptor << /Type /FontDescriptor {descriptor} >> /FirstChar 65 /LastChar 65 /Widths [612.375] >>"
        ),
        "BT /F 20 Tf 30 40 Td (A) Tj ET",
    )
}

#[test]
fn symbol_descent_can_be_above_the_baseline() {
    let text = with_descriptor("/FontBBox [0 130 980 810] /Ascent 915 /Descent 130");
    assert_eq!(text.as_str(), "A");
    let q = text.regions()[0].quad;
    near(q[1], 42.6);
    near(q[5], 58.3);
    near(q[2] - q[0], 12.2475);
}

#[test]
fn oversized_box_only_contracts_when_both_explicit_extremes_repeat() {
    for (desc, low, high) in [
        (
            "/FontBBox [-900 -850 1400 1350] /Ascent 1350 /Descent -850",
            35.,
            55.,
        ),
        ("/FontBBox [-900 -850 1400 1350]", 23., 67.),
        (
            "/FontBBox [-900 -850 1400 1350] /Ascent 1250 /Descent -850",
            23.,
            65.,
        ),
    ] {
        let text = with_descriptor(desc);
        let q = text.regions()[0].quad;
        near(q[1], low);
        near(q[5], high);
    }
}

#[test]
fn negative_positioning_trims_only_overlapping_number_spaces() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>";
    for (next, edge) in [("7", 24.), ("A", 26.)] {
        let text = extract(
            font,
            &format!("BT /F 10 Tf 20 40 Td [( ) 200 ({next})] TJ ET"),
        );
        assert_eq!(text.as_str(), format!(" {next}"));
        assert_eq!(text.regions().len(), 2);
        near(text.regions()[0].quad[2], edge);
        near(text.regions()[1].quad[0], 24.);
    }
    let rotated = extract(font, "BT /F 10 Tf 0 1 -1 0 20 40 Tm [( ) 200 (7)] TJ ET");
    near(rotated.regions()[0].quad[3], 46.);
    near(rotated.regions()[1].quad[1], 44.);
}

#[test]
fn fractional_size_and_kerning_keep_pdf_precision() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>";
    let layer = extract(
        font,
        "BT /F 19.873 Tf 95.32 Tz 20 90 Td [(ABC) 11.25 (DEF) -8.5 (GH)] TJ ET",
    );
    assert_eq!(layer.as_str(), "ABCDEFGH");
    for (index, r) in layer.regions().iter().enumerate() {
        let shift = match index {
            0..=2 => 0.,
            3..=5 => 11.25,
            _ => 2.75,
        };
        let x = 20. + (600. * index as f64 - shift) * 19.873 * 0.9532 / 1000.;
        assert!((r.quad[0] - x).abs() < 1e-10);
    }
}

#[test]
fn vertical_origin_changes_do_not_accumulate_rounding() {
    let font = "<< /Type /Font /Subtype /Type0 /Encoding /Identity-V /BaseFont /Vertical /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Vertical /DW 600 /W2 [1 [-967 270 840 -961 340 895]] >>] >>";
    let layer = extract(font, "BT /F 14 Tf 100 180 Td <00010002> Tj ET");
    assert_eq!(layer.regions().len(), 2);
    let first = layer.regions()[0].quad;
    let second = layer.regions()[1].quad;
    near(first[0], 95.8);
    near(first[1], 180.);
    near(second[0], 95.8);
    assert!((second[1] - first[3]).abs() < 1e-10);
    near(second[3], 180. - 14. * (0.967 + 0.961));
}
