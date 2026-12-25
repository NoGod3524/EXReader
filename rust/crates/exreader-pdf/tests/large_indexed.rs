// SPDX-License-Identifier: MIT

//! Indexed images above the RGBA budget resolve palette colors and color keys
//! before reduction, and keep the source and display limits.

use std::io::Write as _;

use exreader_core::error::{Control, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use flate2::Compression;
use flate2::write::ZlibEncoder;

const WIDTH: usize = 4097;
const HEIGHT: usize = 4096;

/// Compress rows that alternate two indices, one row at a time.
fn columns(width: usize, height: usize, pair: [u8; 2]) -> Vec<u8> {
    let row: Vec<u8> = (0..width).map(|x| pair[x % 2]).collect();
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    for _ in 0..height {
        encoder.write_all(&row).unwrap();
    }
    encoder.finish().unwrap()
}

/// Index 0 is red, 1 blue, 2 green, 3 red and 4 black.
fn document(data: &[u8], width: usize, height: usize, extra: &str) -> PdfDocument {
    let content = b"q 4 0 0 4 0 0 cm /I Do Q";
    let stream = |dict: String, data: &[u8]| {
        [
            format!("<<{dict}/Length {}>>\nstream\n", data.len()).as_bytes(),
            data,
            b"\nendstream",
        ]
        .concat()
    };
    let objects = [
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Count 1/Kids [3 0 R]>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox [0 0 4 4]/Resources <</XObject <</I 5 0 R>>>>/Contents 4 0 R>>".to_vec(),
        stream(String::new(), content),
        stream(
            format!(
                "/Type/XObject/Subtype/Image/Width {width}/Height {height}/BitsPerComponent 8\
                /ColorSpace [/Indexed /DeviceRGB 4 <C80000 0000C8 00FF00 C80000 000000>]\
                /Filter/FlateDecode{extra}"
            ),
            data,
        ),
        stream(
            "/Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8\
            /ColorSpace/DeviceGray"
                .into(),
            &[51],
        ),
        stream(
            "/Type/XObject/Subtype/Image/Width 1/Height 1/ImageMask true/BitsPerComponent 1".into(),
            &[0],
        ),
        stream(
            "/Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8\
            /ColorSpace/DeviceGray/Matte [0]"
                .into(),
            &[51],
        ),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).into_bytes();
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
        "trailer\n<</Root 1 0 R/Size {}>>\nstartxref\n{pos}\n%%EOF",
        objects.len() + 1
    )
    .unwrap();
    PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap()
}

/// Every channel of every pixel, within one unit of raster rounding.
fn assert_page(doc: &PdfDocument, expected: [u8; 4]) {
    let page = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    assert_eq!((page.width, page.height), (4, 4));
    for y in 0..4 {
        for x in 0..4 {
            let pixel = page.pixel_rgba(x, y).unwrap();
            assert!(
                pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
                "({x}, {y}): {pixel:?} instead of {expected:?}"
            );
        }
    }
}

fn status(doc: &PdfDocument, scale: f64) -> Status {
    doc.render(0, scale, &RenderOptions::default(), None)
        .unwrap_err()
        .status
}

#[test]
fn palette_colors_are_averaged_instead_of_indices() {
    // The mean index is 2, whose green color is absent from the image.
    let data = columns(WIDTH, HEIGHT, [1, 3]);
    assert_page(&document(&data, WIDTH, HEIGHT, ""), [100, 0, 100, 255]);
}

#[test]
fn keyed_indices_become_coverage_without_a_color_fringe() {
    let data = columns(WIDTH, HEIGHT, [0, 4]);
    assert_page(
        &document(&data, WIDTH, HEIGHT, "/Mask [0 0]"),
        [127, 127, 127, 255],
    );
    assert_page(
        &document(&data, WIDTH, HEIGHT, "/Mask [0 4]"),
        [255, 255, 255, 255],
    );
    // A soft mask replaces the color key: 20% of (100, 0, 0) over white.
    assert_page(
        &document(&data, WIDTH, HEIGHT, "/Mask [0 4]/SMask 6 0 R"),
        [224, 204, 204, 255],
    );
}

#[test]
fn a_long_edge_uses_the_same_reduction() {
    let data = columns(8193, 9, [1, 3]);
    assert_page(&document(&data, 8193, 9, ""), [100, 0, 100, 255]);
}

#[test]
fn unsupported_layers_and_hostile_sizes_stay_limited() {
    let data = columns(WIDTH, HEIGHT, [0, 4]);
    for extra in ["/Mask 7 0 R", "/Decode [255 0]"] {
        let doc = document(&data, WIDTH, HEIGHT, extra);
        assert_eq!(status(&doc, 1.), Status::Limit, "{extra}");
    }
    // Declared planes far beyond the stream must fail before decoding.
    for (width, height) in [(16384, 16384), (8193, 8193), (16385, 9)] {
        let doc = document(&data, width, height, "/Mask [0 0]");
        assert_eq!(status(&doc, 1.), Status::Limit, "{width}x{height}");
    }
    // A plane above 32 Mi samples is only available as a small preview.
    let doc = document(&columns(8192, 4097, [0, 4]), 8192, 4097, "/Mask [0 0]");
    assert_page(&doc, [127, 127, 127, 255]);
    assert_eq!(status(&doc, 300.), Status::Limit);
}

#[test]
fn malformed_samples_and_keys_are_not_painted() {
    let data = columns(WIDTH, HEIGHT, [0, 4]);
    for extra in ["/Mask [1 0]", "/Mask [0 256]", "/Mask [0]", "/SMask 8 0 R"] {
        let doc = document(&data, WIDTH, HEIGHT, extra);
        assert_eq!(status(&doc, 1.), Status::Format, "{extra}");
    }
    let short = columns(WIDTH, HEIGHT - 1, [0, 4]);
    for bytes in [&data[..data.len() - 1], &short] {
        let doc = document(bytes, WIDTH, HEIGHT, "/Mask [0 0]");
        assert_eq!(status(&doc, 1.), Status::Format);
    }
}

#[test]
fn cancellation_interrupts_the_reduction() {
    let doc = document(
        &columns(WIDTH, HEIGHT, [0, 4]),
        WIDTH,
        HEIGHT,
        "/Mask [0 0]",
    );
    let calls = std::cell::Cell::new(0u32);
    let cancelled = || {
        calls.set(calls.get() + 1);
        calls.get() > 1000
    };
    let control = Control::with_cancel(&cancelled);
    let error = doc
        .render(0, 1., &RenderOptions::default(), Some(&control))
        .unwrap_err();
    assert_eq!(error.status, Status::Cancelled);
    // Without cancellation, each source row polls once.
    assert!(calls.get() < HEIGHT as u32);
}
