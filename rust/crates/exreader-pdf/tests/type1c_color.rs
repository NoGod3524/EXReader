// SPDX-License-Identifier: MIT
//! Native Type 1C masks select coverage using the evaluated fill.
use exreader_core::bitmap::Bitmap;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::io::Write as _;

// Synthetic name-keyed CFF with .notdef and g54. The latter draws a bar
// from (30,230) to (543,345), with a 549-unit advance.
const FONT: &str = "010004020001020001000542617273000102000100101c00310f1c0034111c00041c00561200010200010004673534000000018700020200010005001a1c01f40e1c02251c001e1c00e6151c02011c00731cfdff060e1c000015>";

fn render(paint: &str) -> Bitmap {
    let ops = format!("{paint} BT /T 10 Tf 8.11 9.11 Td <02> Tj ET");
    let objects=[
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 24 24] /Resources << /Font << /T 5 0 R >> /ColorSpace << /Ink [/Separation /Spot /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0 0 0] /N 1 >>] >> >> /Contents 4 0 R >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{ops}\nendstream",ops.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Bars /FirstChar 2 /LastChar 2 /Widths [549] /Encoding << /Type /Encoding /Differences [2 /g54] >> /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+Bars /Flags 4 /FontBBox [0 0 600 400] /Ascent 800 /Descent -200 /FontFile3 6 0 R >> >>".to_owned(),
        format!("<< /Subtype /Type1C /Filter /ASCIIHexDecode /Length {} >>\nstream\n{FONT}\nendstream",FONT.len()),
    ];
    let mut data = b"%PDF-1.5\n".to_vec();
    let mut offsets = Vec::new();
    for (index, obj) in objects.iter().enumerate() {
        offsets.push(data.len());
        writeln!(data, "{} 0 obj\n{obj}\nendobj", index + 1).unwrap();
    }
    let xref = data.len();
    writeln!(data, "xref\n0 7\n0000000000 65535 f ").unwrap();
    for pos in offsets {
        writeln!(data, "{pos:010} 00000 n ").unwrap();
    }
    writeln!(
        data,
        "trailer\n<< /Root 1 0 R /Size 7 >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    let doc =
        PdfDocument::open_reader_memory(&data, &PdfOpenOptions::default().host_fonts_only(), None)
            .unwrap();
    doc.render(0, 1., &RenderOptions::default(), None).unwrap()
}

#[test]
fn converted_spot_tints_match_rgb_coverage() {
    let black = render("0 0 0 rg");
    assert!(black.pixels.iter().any(|&v| v < 200));
    assert_eq!(black.pixels, render("/Ink cs 1 scn").pixels);
    assert_eq!(
        render("0.5 0.5 0.5 rg").pixels,
        render("/Ink cs 0.5 scn").pixels
    );
}

#[test]
fn native_process_ink_retains_the_geometric_pen() {
    let ink = render("0 0 0 1 k");
    let black = render("0 g");
    assert_ne!(ink.pixels, black.pixels);
    // The original pen covers two equal subrows, while the small
    // upright mask applies phase fitting and the display transfer curve.
    assert_eq!(ink.pixel_rgba(10, 11), ink.pixel_rgba(10, 12));
    assert_ne!(ink.pixel_rgba(10, 11), Some([255; 4]));
    #[cfg(feature = "icc")]
    assert_eq!(ink.pixel_rgba(10, 11), Some([133, 127, 137, 255]));
    assert_eq!(black.pixel_rgba(10, 11), Some([174, 174, 174, 255]));
    assert_eq!(black.pixel_rgba(10, 12), Some([122, 122, 122, 255]));
}
