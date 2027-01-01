// SPDX-License-Identifier: MIT
//! Shared semantic-text contracts for native and WebAssembly consumers.
use exreader_core::fixed::FixedDocument;
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::fmt::Write as _;

fn document(font: &str, content: &str) -> PdfDocument {
    let mut bytes = "%PDF-1.7\n".to_string();
    let mut directory = "xref\n0 5\n0000000000 65535 f \n".to_string();
    for (i,object) in [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 180] /Contents 4 0 R /Resources << /Font << /F {font} >> >> >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream",content.len()),
    ].iter().enumerate(){
        writeln!(directory,"{:010} 00000 n ",bytes.len()).unwrap();
        writeln!(bytes,"{} 0 obj\n{object}\nendobj",i+1).unwrap();
    }
    let offset = bytes.len();
    writeln!(
        bytes,
        "{directory}trailer << /Size 5 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )
    .unwrap();
    PdfDocument::open_memory(bytes.as_bytes(), &PdfOpenOptions::default(), None).unwrap()
}

#[test]
fn decimal_advances_and_marked_line_offsets() {
    let pdf = document(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
        "BT /F 12 Tf 20 90 Td (alpha beta gamma del) Tj /P << /MCID 7 >> BDC 0 -24 Td (test) Tj EMC ET",
    );
    let layer = pdf.load_text(0, None).unwrap();
    assert_eq!(layer.as_str(), "alpha beta gamma del\ntest");
    for (i, region) in layer.regions().iter().take(20).enumerate() {
        assert!((region.quad[0] - (20. + 7.2 * i as f64)).abs() < 1e-6);
    }
    assert_eq!(layer.mcids().len(), 1);
    assert_eq!((layer.mcids()[0].start, layer.mcids()[0].end), (21, 25));
}

#[test]
fn projection_keeps_unassigned_utf16_codes() {
    let pdf = document(
        "<< /Type /Font /Subtype /Type0 /Encoding /UniGB-UTF16-H /DescendantFonts [<< /Subtype /CIDFontType2 /DW 1000 >>] >>",
        "BT /F 10 Tf 10 30 Td <0041> Tj 18 0 Td <05D1> Tj 18 0 Td <0042> Tj ET",
    );
    let text = pdf.load_text(0, None).unwrap();
    assert_eq!(text.as_str(), "A \u{05d1} B");
    assert_eq!(text.regions().len(), 3);
}

/// Show each `xnsh14` code at its own origin. Every glyph is half an em wide.
fn overlay_text(mode: u8, marks: &[(u8, f64, f64)]) -> String {
    let mut names = String::new();
    let mut show = String::new();
    for &(code, x, y) in marks {
        write!(names, "{code} /char{code:02x} ").unwrap();
        write!(show, "1 0 0 1 {x} {y} Tm <{code:02X}> Tj ").unwrap();
    }
    let font = format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /xnsh14 /FirstChar 1 /LastChar 255 /Widths [{}] /Encoding << /Differences [{names}] >> >>",
        "500 ".repeat(255)
    );
    document(&font, &format!("BT {mode} Tr /F 10 Tf {show}ET"))
        .load_text(0, None)
        .unwrap()
        .as_str()
        .to_owned()
}

#[test]
fn overlay_marks_belong_to_the_stem_under_their_center() {
    let word = [
        (16, 5., 23.),
        (0x49, 5., 20.),
        (9, 10., 23.),
        (0x4b, 10., 20.),
        (13, 15., 24.),
        (64, 15., 20.),
    ];
    assert_eq!(overlay_text(3, &word), "\u{623}\u{646}\u{62a}");
    // A mark is often set off from the origin of its stem.
    let mut shifted = word;
    shifted[0].1 = 7.;
    shifted[2].1 = 8.;
    shifted[4].1 = 17.4;
    assert_eq!(overlay_text(3, &shifted), "\u{623}\u{646}\u{62a}");
    // The wrong side, two equal marks, a mark without a stem and a mark
    // between two stems all leave the run unresolved.
    for bad in [
        &[(9, 5., 17.), (0x4b, 5., 20.)][..],
        &[(9, 5., 23.), (9, 5., 23.), (0x4b, 5., 20.)],
        &[(9, 9., 23.), (0x40, 5., 20.)],
        &[(9, 7.5, 23.), (0x50, 5., 20.), (0x50, 10., 20.)],
    ] {
        assert_eq!(overlay_text(3, bad), "\u{fffd}".repeat(bad.len()));
    }
}

#[test]
fn overlay_runs_split_by_position_and_infer_word_spaces() {
    // The gap between the stems is .3 em. The last one starts another run.
    let words = [(0x40, 5., 20.), (0x40, 13., 20.), (0x40, 18., 20.)];
    assert_eq!(overlay_text(3, &words), "\u{627}\u{627} \u{627}");
    // A comma takes its space on the side of the following word.
    let list = [(0x40, 5., 20.), (0x2c, 10., 20.), (0x40, 15., 20.)];
    assert_eq!(overlay_text(3, &list), "\u{627}\u{60c} \u{627}");
    // An unresolved run does not affect a distant one on the same line.
    let apart = [(9, 5., 23.), (0x40, 60., 20.)];
    assert_eq!(overlay_text(3, &apart), "\u{fffd}\u{627}");
    assert_eq!(overlay_text(0, &apart), "\u{fffd} \u{627}");
}

#[test]
fn two_overlay_components_share_one_marked_letter() {
    let pdf = document(
        "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+xnsh14 /FirstChar 64 /LastChar 64 /Widths [500] /Encoding << /Differences [13 /char0d 64 /char40] >> >>",
        "BT 3 Tr /F 10 Tf /P << /MCID 2 >> BDC 10 34 Td <0D> Tj 0 -4 Td <40> Tj EMC ET",
    );
    let text = pdf.load_text(0, None).unwrap();
    assert_eq!(text.as_str(), "\u{623}");
    assert_eq!(text.regions().len(), 1);
    assert_eq!((text.mcids()[0].start, text.mcids()[0].end), (0, 2));
}
