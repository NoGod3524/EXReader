// SPDX-License-Identifier: MIT
//! Verify that oversized fax pages stay packed up to display sampling.
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::io::Write as _;

fn doc(transform: &str, extra: &str) -> PdfDocument {
    // A vertical-zero Group 4 run repeats the initial white reference
    // line. The indexed palette maps that sample to dark blue.
    let mut fax = vec![255; 512];
    fax.extend([0, 16, 1]);
    let op = format!("q {transform} cm /I Do Q");
    let mut image=format!("<</Type/XObject/Subtype/Image/Width 4097/Height 4096/BitsPerComponent 1/ColorSpace [/Indexed/DeviceRGB 1 <ffffff002060>]/Filter/CCITTFaxDecode/DecodeParms <</K -1/Columns 4097/Rows 4096>> {extra} /Length {}>>\nstream\n",fax.len()).into_bytes();
    image.extend(fax);
    image.extend_from_slice(b"\nendstream");
    pdf(&op, image, None)
}

fn pdf(op: &str, image: Vec<u8>, mask: Option<Vec<u8>>) -> PdfDocument {
    let mut objects=vec![
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Count 1/Kids [3 0 R]>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox [0 0 8 8]/Resources <</XObject <</I 5 0 R>>>> /Contents 4 0 R>>".to_vec(),
        format!("<</Length {}>>\nstream\n{op}\nendstream",op.len()).into_bytes(),
        image
    ];
    objects.extend(mask);
    let size = objects.len() + 1;
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n").into_bytes();
    for (i, obj) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj", i + 1).unwrap();
        pdf.extend_from_slice(obj);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let pos = pdf.len();
    pdf.extend(xref);
    writeln!(
        pdf,
        "trailer\n<</Root 1 0 R/Size {size}>>\nstartxref\n{pos}\n%%EOF"
    )
    .unwrap();
    PdfDocument::open_memory(&pdf, &PdfOpenOptions::default(), None).unwrap()
}

#[test]
fn indexed_group4_matches_rounded_edges_in_both_orientations() {
    for m in ["4.4 0 0 4.4 1.4 1.4", "0 4.4 -4.4 0 5.8 1.4"] {
        let im = doc(m, "")
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap();
        for y in 0..8 {
            for x in 0..8 {
                let expected = if (1..6).contains(&x) && (2..7).contains(&y) {
                    [0, 32, 96, 255]
                } else {
                    [255; 4]
                };
                assert_eq!(im.pixel_rgba(x, y), Some(expected), "{m} at {x},{y}");
            }
        }
    }
}
#[test]
fn large_fax_requires_non_interpolated_preview() {
    for (m, extra) in [
        ("4 0 0 4 0 0", "/Interpolate true"),
        ("1200 0 0 1200 0 0", ""),
    ] {
        let error = doc(m, extra)
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap_err();
        assert_eq!(error.status, Status::Limit);
    }
}

fn jbig(mask: bool, width: u32, extra: &str) -> PdfDocument {
    let mut stream = Vec::new();
    let mut segment = |id: u32, kind, body: &[u8]| {
        stream.extend(id.to_be_bytes());
        stream.extend([kind, 0, 1]);
        stream.extend((body.len() as u32).to_be_bytes());
        stream.extend_from_slice(body);
    };
    let mut body = Vec::new();
    body.extend(width.to_be_bytes());
    body.extend(4096u32.to_be_bytes());
    body.extend([0; 11]);
    segment(1, 48, &body);
    body.truncate(17);
    body.push(1); // MMR generic region
    body.extend([255; 512]);
    body.extend([0, 16, 1]);
    segment(2, 38, &body);
    segment(3, 49, &[]);
    let color = if mask {
        "/ImageMask true"
    } else {
        "/ColorSpace /DeviceGray"
    };
    let mut image=format!("<< /Type /XObject /Subtype /Image /Width 4097 /Height 4096 /BitsPerComponent 1 {color} /Filter /JBIG2Decode {extra} /Length {} >>\nstream\n",stream.len()).into_bytes();
    image.extend(stream);
    image.extend_from_slice(b"\nendstream");
    let op = "q 4 0 0 4 2 2 cm /I Do Q";
    if mask {
        let source=b"<</Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8/ColorSpace/DeviceRGB/Mask 6 0 R/Length 3>>\nstream\n\x80\x40\x20\nendstream".to_vec();
        pdf(op, source, Some(image))
    } else {
        pdf(op, image, None)
    }
}

#[test]
fn packed_jbig2_scan_and_explicit_mask_honor_decode() {
    for mask in [false, true] {
        for inverted in [false, true] {
            let doc = jbig(mask, 4097, if inverted { "/Decode [1 0]" } else { "" });
            let image = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
            let expected = if !inverted {
                [255; 4]
            } else if mask {
                [128, 64, 32, 255]
            } else {
                [0, 0, 0, 255]
            };
            assert_eq!(image.pixel_rgba(4, 4), Some(expected));
            assert_eq!(image.pixel_rgba(0, 0), Some([255; 4]));
        }
    }
    let error = jbig(false, 4098, "")
        .render(0, 1., &RenderOptions::default(), None)
        .unwrap_err();
    assert_eq!(error.status, Status::Format);
}

#[test]
fn ordinary_gray_preview_integrates_thin_rules_and_ignores_row_padding() {
    use exreader_core::fixed::TileRect;
    for (decode, level) in [("", 51), ("/Decode [1 0]", 204)] {
        // The four white columns are at x=2,7,12,17. Both nearest
        // subsamples miss them when reducing five source columns to one.
        let mut image=format!("<</Type/XObject/Subtype/Image/Width 20/Height 20/BitsPerComponent 1/ColorSpace/DeviceGray {decode} /Length 60>>\nstream\n").into_bytes();
        image.extend_from_slice(&[0x21, 0x08, 0x4f].repeat(20));
        image.extend_from_slice(b"\nendstream");
        let doc = pdf("q 4 0 0 4 2 2 cm /I Do Q", image, None);
        let options = RenderOptions::default();
        let full = doc.render(0, 1., &options, None).unwrap();
        let rect = TileRect {
            x: 2,
            y: 2,
            width: 4,
            height: 4,
        };
        let tile = doc.render_tile(0, 1., rect, &options, None).unwrap();
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(tile.pixel_rgba(x, y), Some([level, level, level, 255]));
                assert_eq!(full.pixel_rgba(x + 2, y + 2), tile.pixel_rgba(x, y));
            }
        }
    }
}

#[test]
fn ordinary_gray_reduction_boundary_uses_both_rounded_edges() {
    let first_row = |width, height: usize, matrix: &str| {
        let mut image=format!("<</Type/XObject/Subtype/Image/Width {width}/Height {height}/BitsPerComponent 1/ColorSpace/DeviceGray/Length {height}>>\nstream\n").into_bytes();
        image.extend_from_slice(&vec![0x80; height]);
        image.extend_from_slice(b"\nendstream");
        let doc = pdf(&format!("q {matrix} cm /I Do Q"), image, None);
        let bitmap = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
        std::array::from_fn::<_, 6, _>(|i| bitmap.pixel_rgba(i as u32 + 1, 3).unwrap()[0])
    };
    let aligned = "4 0 0 4 2 2";
    for (w, h, first, second) in [
        (2, 2, 255, 255),
        (4, 4, 255, 0),
        (5, 6, 255, 0),
        (6, 5, 128, 0),
        (6, 6, 170, 0),
        (7, 6, 146, 0),
    ] {
        assert_eq!(first_row(w, h, aligned), [255, first, second, 0, 0, 255]);
    }
    // Endpoints 1.4 and 5.8 span five device pixels. The
    // reduction threshold is therefore eight source samples per axis.
    let offset = "4.4 0 0 4.4 1.4 1.4";
    assert_eq!(first_row(7, 7, offset), [255, 0, 0, 0, 0, 255]);
    assert_eq!(first_row(8, 8, offset), [159, 0, 0, 0, 0, 255]);
}
