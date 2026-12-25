// SPDX-License-Identifier: MIT
//! Opaque RGB expansion and the PDF image features that must bypass it.

use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::io::Write as _;

fn pixel(extra: &str) -> [u8; 4] {
    let content = b"q 4 0 0 4 0 0 cm /I Do Q";
    let image = format!(
        "<</Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8/ColorSpace/DeviceRGB {extra}/Length 3>>\nstream\n\x20\x40\x60\nendstream"
    );
    let objects = [
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Count 1/Kids [3 0 R]>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox [0 0 4 4]/Resources <</XObject <</I 5 0 R>>>> /Contents 4 0 R>>".to_vec(),
        [format!("<</Length {}>>\nstream\n",content.len()).as_bytes(), content.as_slice(), b"\nendstream"].concat(),
        image.into_bytes(),
        b"<</Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8/ColorSpace/DeviceGray/Length 1>>\nstream\n\x80\nendstream".to_vec()
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut xref = b"xref\n0 7\n0000000000 65535 f \n".to_vec();
    for (index, object) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", bytes.len()).unwrap();
        writeln!(bytes, "{} 0 obj", index + 1).unwrap();
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let pos = bytes.len();
    bytes.extend_from_slice(&xref);
    writeln!(
        bytes,
        "trailer\n<</Root 1 0 R/Size 7>>\nstartxref\n{pos}\n%%EOF"
    )
    .unwrap();

    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let page = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    page.pixel_rgba(1, 1).unwrap()
}

#[test]
fn opaque_rgb_still_respects_decode_and_masks() {
    assert_eq!(pixel(""), [32, 64, 96, 255]);
    assert_eq!(pixel("/Intent/Saturation"), [32, 64, 96, 255]);
    assert_eq!(pixel("/Decode [1 0 0 1 1 0]"), [223, 64, 159, 255]);
    assert_eq!(pixel("/Mask [32 32 64 64 96 96]"), [255; 4]);
    assert_eq!(pixel("/SMask 6 0 R"), [143, 159, 175, 255]);
}
