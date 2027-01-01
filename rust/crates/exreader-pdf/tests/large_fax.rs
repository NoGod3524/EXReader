// SPDX-License-Identifier: MIT
//! Encoded fax streams and oversized scans that stay packed up to display sampling.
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

fn wrapped_fax(filters: &str, parms: &str, payload: &[u8]) -> Result<[u8; 4], Status> {
    let mut image = format!(
        "<</Type/XObject/Subtype/Image/Width 8/Height 8/BitsPerComponent 1/ColorSpace/DeviceGray\
         /Decode [1 0]/Filter [{filters} /CCITTFaxDecode]\
         /DecodeParms [{parms} <</K -1/Columns 8/Rows 8>>]/Length {}>>\nstream\n",
        payload.len()
    )
    .into_bytes();
    image.extend_from_slice(payload);
    image.extend_from_slice(b"\nendstream");
    pdf("q 8 0 0 8 0 0 cm /I Do Q", image, None)
        .render(0, 1., &RenderOptions::default(), None)
        .map(|bmp| bmp.pixel_rgba(3, 3).unwrap())
        .map_err(|err| err.status)
}

#[test]
fn group4_filter_chain_preserves_parameter_slots() {
    // Eight vertical-zero codes and EOFB give ff 00 10 01. Inverting
    // /Decode makes the scan visibly different from a skipped image.
    for (filters, params, payload) in [
        ("/ASCII85Decode", "null", b"rr<T2~>".as_slice()),
        ("/RunLengthDecode", "null", &[3, 255, 0, 16, 1, 128]),
        (
            "/ASCIIHexDecode /RunLengthDecode",
            "null null",
            b"03ff00100180>",
        ),
        (
            "/LZWDecode",
            "<</EarlyChange 0>>",
            &[128, 63, 192, 1, 0, 12, 4],
        ),
    ] {
        assert_eq!(
            wrapped_fax(filters, params, payload),
            Ok([0, 0, 0, 255]),
            "{filters}"
        );
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&[1, 255, 1, 16, 241]).unwrap(); // PNG Sub row
    assert_eq!(
        wrapped_fax(
            "/FlateDecode",
            "<</Predictor 15/Columns 4>>",
            &z.finish().unwrap()
        ),
        Ok([0, 0, 0, 255])
    );
}

#[test]
fn fax_rejects_truncated_wrappers_and_unconsumed_bytes() {
    for (filter, payload) in [
        ("/ASCII85Decode", b"rr<T2~".as_slice()),
        ("/ASCIIHexDecode", b"ff001001>x"),
        ("/RunLengthDecode", &[3, 255, 0, 16, 1]),
        ("/LZWDecode", &[128, 63, 192, 1, 0]),
    ] {
        assert_eq!(
            wrapped_fax(filter, "null", payload),
            Err(Status::Format),
            "{filter}"
        );
    }
}

#[test]
fn wrapped_inline_fax_uses_the_outer_ei_delimiter() {
    let content = "q 8 0 0 8 0 0 cm BI /W 8 /H 8 /BPC 1 /CS /DeviceGray /D [1 0] \
        /F [/A85 /CCF] /DP [null <</K -1/Columns 8/Rows 8>>] ID rr<T2~> EI Q";
    let bmp = pdf(content, b"null".to_vec(), None)
        .render(0, 1., &RenderOptions::default(), None)
        .unwrap();
    assert_eq!(bmp.pixel_rgba(3, 3).unwrap(), [0, 0, 0, 255]);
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
fn jbig2_page_info_can_define_a_uniform_stencil() {
    // No regions are required to paint the default pixel. Exercise a width
    // that does not align to a byte, including the case with no EndOfPage.
    let stencil = |flags, page, tail: &[u8]| {
        let mut data = vec![
            0, 0, 0, 0, 48, 0, page, 0, 0, 0, 19, 0, 0, 0, 13, 0, 0, 0, 4,
        ];
        data.extend([0; 8]);
        data.extend([flags, 0, 0]);
        data.extend(tail);
        let mut image = format!("<< /Type /XObject /Subtype /Image /Width 13 /Height 4 /ImageMask true /BitsPerComponent 1 /Filter /JBIG2Decode /Length {} >>\nstream\n",data.len()).into_bytes();
        image.extend(data);
        image.extend_from_slice(b"\nendstream");
        pdf("q 1 0 0 rg 4 0 0 4 2 2 cm /I Do Q", image, None).render(
            0,
            1.,
            &RenderOptions::default(),
            None,
        )
    };
    let end = &[0, 0, 0, 1, 49, 0, 1, 0, 0, 0, 0];
    for extra in [&[][..], &end[..]] {
        assert_eq!(
            stencil(64, 1, extra).unwrap().pixel_rgba(4, 4),
            Some([255; 4])
        );
        assert_eq!(
            stencil(68, 1, extra).unwrap().pixel_rgba(4, 4),
            Some([255, 0, 0, 255])
        );
    }
    for invalid in [
        stencil(128, 1, &[]),
        stencil(0, 0, &[]),
        stencil(64, 1, &end[..10]),
        stencil(0, 2, end),
    ] {
        assert_eq!(invalid.unwrap_err().status, Status::Format);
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
