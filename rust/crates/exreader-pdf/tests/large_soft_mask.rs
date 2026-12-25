// SPDX-License-Identifier: MIT

//! A soft mask may exceed a full RGBA bitmap budget even for a tiny viewport.

use std::io::Write as _;

use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use flate2::Compression;
use flate2::write::ZlibEncoder;

fn document(matte: bool, truncated: bool) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    // One column above the full 16 Mi-pixel limit. Generate by rows so the
    // test does not need to retain the inflated mask either.
    for _ in 0..4096 {
        encoder.write_all(&[128; 4097]).unwrap();
    }
    let mut mask = encoder.finish().unwrap();
    if truncated {
        mask.pop();
    }
    let extra = if matte { "/Matte [0 0 0]" } else { "" };
    let content = b"q 4 0 0 4 0 0 cm /I Do Q";
    let mut image = format!(
        "<< /Type /XObject /Subtype /Image /Width 4097 /Height 4096 /BitsPerComponent 8 \
        /ColorSpace /DeviceGray /Filter /FlateDecode {extra} /Length {} >>\nstream\n",
        mask.len()
    )
    .into_bytes();
    image.extend_from_slice(&mask);
    image.extend_from_slice(b"\nendstream");
    let objects = [
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Count 1/Kids [3 0 R]>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox [0 0 4 4]/Resources <</XObject <</I 5 0 R>>>> /Contents 4 0 R>>".to_vec(),
        [format!("<</Length {}>>\nstream\n",content.len()).as_bytes(), content.as_slice(), b"\nendstream"].concat(),
        b"<</Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8/ColorSpace/DeviceRGB/SMask 6 0 R/Length 3>>\nstream\n\0\0\0\nendstream".to_vec(),
        image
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
    bytes
}

#[test]
fn large_gray_mask_reduces_even_when_source_is_small() {
    let bytes = document(false, false);
    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let page = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    assert_eq!((page.width, page.height), (4, 4));
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(page.pixel_rgba(x, y), Some([127, 127, 127, 255]));
        }
    }
}

#[test]
fn oversized_mask_still_checks_payload_and_matte_dimensions() {
    for (matte, truncated) in [(true, false), (false, true)] {
        let bytes = document(matte, truncated);
        let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
        let error = doc
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap_err();
        assert_eq!(error.status, Status::Format);
    }
}
