// SPDX-License-Identifier: MIT
//! Type 1 Differences with and without a reliable Unicode mapping.
use exreader_core::fixed::FixedDocument;
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::fmt::Write as _;

fn document(names: &[&str]) -> PdfDocument {
    let mut differences = String::new();
    for (i, n) in names.iter().enumerate() {
        write!(differences, "{} /{n} ", i + 33).unwrap();
    }
    let mut bytes = "%PDF-1.7\n".to_string();
    let mut directory = "xref\n0 5\n0000000000 65535 f \n".to_string();
    let mut content = String::from("BT /F 10 Tf ");
    for i in 0..names.len() {
        write!(
            content,
            "1 0 0 1 10 {} Tm <{:02X}> Tj ",
            5000 - 20 * i,
            i + 33
        )
        .unwrap();
    }
    content.push_str("ET");
    let widths = "500 ".repeat(names.len());
    for (i, object) in [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 5200] /Contents 4 0 R /Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Plain /FirstChar 33 /LastChar {} /Widths [{widths}] /Encoding << /Differences [{differences}] >> >> >> >> >>", 32 + names.len()),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
    ]
    .iter()
    .enumerate()
    {
        writeln!(directory, "{:010} 00000 n ", bytes.len()).unwrap();
        writeln!(bytes, "{} 0 obj\n{object}\nendobj", i + 1).unwrap();
    }
    let offset = bytes.len();
    writeln!(
        bytes,
        "{directory}trailer << /Size 5 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )
    .unwrap();
    PdfDocument::open_reader_memory(bytes.as_bytes(), &PdfOpenOptions::default(), None).unwrap()
}

#[test]
fn tex_names_do_not_override_unmapped_codes_without_outline_evidence() {
    // The same Differences table is read through exr_fixed_page_text in the
    // native reader. Include Adobe names and an explicit Unicode name alongside
    // TeX-only names, variants and names absent from both vocabularies.
    let cases = [
        ("A", "A"),
        ("space", " "),
        ("alpha", "α"),
        ("suppress", "\u{fffd}"),
        ("circledot", "\u{fffd}"),
        ("circledot.alt", "\u{fffd}"),
        ("circleplus", "⊕"),
        ("simpleunknown", "\u{fffd}"),
        ("Rfractur", "\u{fffd}"),
        ("arrowbothv", "\u{fffd}"),
        ("arrowsquiggleleft", "\u{fffd}"),
        ("Finv", "\u{fffd}"),
        ("Dbar", "\u{fffd}"),
        ("notgreater", "≯"),
        ("Uni1234", "\u{fffd}"),
        ("uni03A9", "Ω"),
        ("fl", "ﬂ"),
        ("aacute", "á"),
        ("V", "V"),
        ("unknownzz", "\u{fffd}"),
    ];
    let doc = document(&cases.map(|(name, _)| name));
    let text = doc.load_text(0, None).unwrap();
    assert_eq!(text.regions().len(), cases.len());
    for (region, (name, expected)) in text.regions().iter().zip(cases) {
        assert_eq!(&text.as_str()[region.start..region.end], expected, "{name}");
    }
}
