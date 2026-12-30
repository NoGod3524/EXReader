// SPDX-License-Identifier: MIT
//! Page bounds must survive the PDF page-tree walk at double precision.
use exreader_core::fixed::FixedDocument;
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::fmt::Write as _;

#[test]
fn inherited_page_boxes_preserve_fractional_components() {
    let mut pdf = String::from("%PDF-1.7\n");
    let mut xref = String::from("xref\n0 11\n0000000000 65535 f \n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 5 /MediaBox 6 0 R >>",
        "<< /Type /Pages /Parent 2 0 R /Kids [7 0 R 4 0 R 5 0 R] /Count 3 /CropBox [901.4 823.1234567 0.1234567 0.75] >>",
        "<< /Type /Page /Parent 3 0 R >>",
        "<< /Type /Page /Parent 3 0 R /CropBox [1.125 1.5 289.4444444 1200] >>",
        "[0 0 594.9876543 853.5432167]",
        // The first child overrides a box needed by its siblings.
        "<< /Type /Page /Parent 3 0 R /MediaBox [20 40 400 500] >>",
        // Start another group without an inherited crop.
        "<< /Type /Pages /Parent 2 0 R /Kids [9 0 R 10 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 8 0 R /CropBox [1 2 12 14] >>",
        "<< /Type /Page /Parent 8 0 R >>",
    ];
    for (i, obj) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{obj}\nendobj", i + 1).unwrap();
    }
    let start = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer << /Root 1 0 R /Size 11 >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    let doc = PdfDocument::open_memory(pdf.as_bytes(), &PdfOpenOptions::default(), None).unwrap();
    for (i, expected) in [
        [20., 40., 400., 500.],
        [0.123_456_7, 0.75, 594.987_654_3, 823.123_456_7],
        [1.125, 1.5, 289.444_444_4, 853.543_216_7],
        [1., 2., 12., 14.],
        [0., 0., 594.987_654_3, 853.543_216_7],
    ]
    .into_iter()
    .enumerate()
    {
        let actual = doc.page_at(i).unwrap().geometry.bounds;
        for (a, b) in actual.into_iter().zip(expected) {
            assert!((a - b).abs() < 1e-10, "page {i}, {a} vs {b}");
        }
    }
}

#[test]
fn decimal_box_arithmetic_preserves_integral_pixel_boundary() {
    let mut pdf = String::from("%PDF-1.7\n");
    let mut xref = String::from("xref\n0 5\n0000000000 65535 f \n");
    for (index, object) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox 4 0 R >>",
        "<< /Type /Page /Parent 2 0 R >>",
        "[+0. -0.1234567 % ignored 500\n612.3600 792.24]",
    ]
    .iter()
    .enumerate()
    {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let start = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer << /Root 1 0 R /Size 5 >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    let doc = PdfDocument::open_memory(pdf.as_bytes(), &PdfOpenOptions::default(), None).unwrap();
    let [_, y, width, height] = doc.page_at(0).unwrap().geometry.bounds;
    assert_eq!(y.to_bits(), (-0.123_456_700_000_000_02_f64).to_bits());
    assert_eq!(width.to_bits(), 612.359_999_999_999_9_f64.to_bits());
    assert_eq!(height.to_bits(), 792.24_f64.to_bits());
    assert_eq!((width * (640. / width)).ceil() as u32, 641);
}
