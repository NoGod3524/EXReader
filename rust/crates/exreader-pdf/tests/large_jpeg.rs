// SPDX-License-Identifier: MIT
//! An oversized DCT image may be reduced without allocating a full canvas.
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::io::Write as _;

// One DC category and an AC end-of-block code, both one zero bit.
// All-zero 8x8 coefficients reconstruct the neutral sample 128.
fn neutral(width: u16, height: u16, frame: u8) -> Vec<u8> {
    let mut bytes = vec![255, 216, 255, 219, 0, 67, 0];
    bytes.extend([1; 64]);
    bytes.extend([255, frame, 0, 17, 8]);
    bytes.extend(height.to_be_bytes());
    bytes.extend(width.to_be_bytes());
    bytes.extend([3, 1, 17, 0, 2, 17, 0, 3, 17, 0]);
    for index in [0, 16] {
        bytes.extend([255, 196, 0, 20, index, 1]);
        bytes.extend([0; 16]);
    }
    bytes.extend([255, 218, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
    let bits = usize::from(width).div_ceil(8) * usize::from(height).div_ceil(8) * 6;
    bytes.resize(bytes.len() + bits / 8, 0);
    if !bits.is_multiple_of(8) {
        bytes.push(255 >> (bits % 8));
    }
    bytes.extend([255, 217]);
    bytes
}

fn document(data: &[u8], width: u32, height: u32, space: &str, extra: &str) -> PdfDocument {
    let content = b"q 4 0 0 4 0 0 cm /I Do Q";
    let mut image=format!("<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /BitsPerComponent 8 /ColorSpace /{space} /Filter /DCTDecode {extra} /Length {} >>\nstream\n",data.len()).into_bytes();
    image.extend_from_slice(data);
    image.extend_from_slice(b"\nendstream");
    let objects = [
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Count 1/Kids [3 0 R]>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox [0 0 4 4]/Resources <</XObject <</I 5 0 R>>>> /Contents 4 0 R>>".to_vec(),
        [format!("<</Length {}>>\nstream\n",content.len()).as_bytes(),content.as_slice(),b"\nendstream"].concat(),
        image,
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut xref = b"xref\n0 6\n0000000000 65535 f \n".to_vec();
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
        "trailer\n<</Root 1 0 R/Size 6>>\nstartxref\n{pos}\n%%EOF"
    )
    .unwrap();
    PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap()
}

#[test]
fn non_multiple_rgb_scanlines_include_the_last_row_and_column() {
    let data = neutral(8193, 9, 192);
    let doc = document(&data, 8193, 9, "DeviceRGB", "");
    let im = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(im.pixel_rgba(x, y), Some([128, 128, 128, 255]));
        }
    }
}

#[test]
fn oversized_streams_reject_buffered_or_inconsistent_layouts() {
    let data = neutral(8193, 9, 192);
    let progressive = neutral(8193, 9, 194);
    let reject = |doc: PdfDocument, status| {
        let err = doc
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap_err();
        assert_eq!(err.status, status);
    };
    reject(
        document(&progressive, 8193, 9, "DeviceRGB", ""),
        Status::Limit,
    );
    reject(document(&data, 8193, 9, "DeviceGray", ""), Status::Limit);
    reject(document(&data, 8193, 10, "DeviceRGB", ""), Status::Format);
    reject(document(&data, 16385, 9, "DeviceRGB", ""), Status::Limit);
    reject(
        document(&data, 10000, 10000, "DeviceRGB", ""),
        Status::Limit,
    );
    reject(
        document(&data[..data.len() - 2], 8193, 9, "DeviceRGB", ""),
        Status::Format,
    );
    reject(
        document(
            &data,
            8193,
            9,
            "DeviceRGB",
            "/DecodeParms << /ColorTransform 1 >>",
        ),
        Status::Format,
    );
}

#[test]
fn compressed_dc_preview_checks_restart_and_final_entropy() {
    // A 4:2:0 MCU contains six 8x8 blocks. 8208 square exceeds 64 Mi
    // pixels, so even the scanline pixel decoder must not be used.
    let mut data = neutral(16, 16, 192);
    let frame = data.windows(2).position(|w| w == [255, 192]).unwrap();
    data[frame + 5..frame + 7].copy_from_slice(&8208u16.to_be_bytes());
    data[frame + 7..frame + 9].copy_from_slice(&8208u16.to_be_bytes());
    data[frame + 11] = 0x22;
    let sos = data.windows(2).position(|w| w == [255, 218]).unwrap();
    data.truncate(sos + 14);
    data.splice(sos..sos, [255, 221, 0, 4, 2, 1]);
    let mut restart = 0;
    for row in 0..513 {
        // 513 MCUs per restart interval. Fill 4 padding bits with ones.
        data.extend([0; 769]);
        data.push(15);
        if row != 512 {
            data.extend([255, 208 + (row % 8) as u8]);
            if restart == 0 {
                restart = data.len() - 1;
            }
        }
    }
    data.extend([255, 217]);
    let render = |data: &[u8]| {
        document(data, 8208, 8208, "DeviceRGB", "").render(0, 1., &RenderOptions::default(), None)
    };
    let im = render(&data).unwrap();
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(im.pixel_rgba(x, y), Some([128, 128, 128, 255]));
        }
    }
    data[restart] = 209;
    assert_eq!(render(&data).unwrap_err().status, Status::Format);
    data[restart] = 208;
    data.pop();
    assert_eq!(render(&data).unwrap_err().status, Status::Format);
}
