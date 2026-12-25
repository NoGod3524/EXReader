// SPDX-License-Identifier: MIT

//! A small view averages large direct Flate samples in blocks before drawing.
//! The reference draws the same block means as an ordinary, smaller image.

use std::io::Write as _;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use flate2::Compression;
use flate2::write::ZlibEncoder;

/// Odd on both axes and barely above 8 Mi samples.
const WIDTH: usize = 2049;
const HEIGHT: usize = 4095;
const PLACED: &str = "q 58.5 0 0 61.25 2.25 1.5 cm /I Do Q";

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

/// Thin strokes and a ramp, which point sampling and averaging draw differently.
fn pattern(width: usize, height: usize, channels: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height * channels);
    for y in 0..height {
        for x in 0..width {
            let stroke = if (x * 3 + y) % 29 < 3 { 10 } else { 240 };
            let color = [stroke, if y % 17 < 2 { 30 } else { 220 }, (x / 9 + y) as u8];
            out.extend_from_slice(&color[..channels]);
        }
    }
    out
}

/// Rounded means of 2x2 blocks, with partial blocks on odd edges.
fn halve(data: &[u8], width: usize, height: usize, channels: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(2) {
            for k in 0..channels {
                let (mut sum, mut count) = (0, 0);
                for sy in y..(y + 2).min(height) {
                    for sx in x..(x + 2).min(width) {
                        sum += u32::from(data[(sy * width + sx) * channels + k]);
                        count += 1;
                    }
                }
                out.push(((sum + count / 2) / count) as u8);
            }
        }
    }
    out
}

struct Image<'a> {
    width: usize,
    height: usize,
    space: &'a str,
    /// A complete zlib stream.
    data: &'a [u8],
    extra: &'a str,
}

impl Image<'_> {
    fn object(&self) -> Vec<u8> {
        stream(
            &format!(
                "/Type/XObject/Subtype/Image/Width {}/Height {}/BitsPerComponent 8\
                /ColorSpace/{}/Filter/FlateDecode{}",
                self.width, self.height, self.space, self.extra
            ),
            self.data,
        )
    }
}

fn rgb<'a>(width: usize, height: usize, data: &'a [u8], extra: &'a str) -> Image<'a> {
    Image {
        width,
        height,
        space: "DeviceRGB",
        data,
        extra,
    }
}

fn gray<'a>(width: usize, height: usize, data: &'a [u8], extra: &'a str) -> Image<'a> {
    Image {
        space: "DeviceGray",
        ..rgb(width, height, data, extra)
    }
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    [
        format!("<<{dict}/Length {}>>\nstream\n", data.len()).as_bytes(),
        data,
        b"\nendstream",
    ]
    .concat()
}

/// `/I` is the first image. The second one is object 6, a mask of the first.
fn document(content: &str, images: &[Image<'_>]) -> PdfDocument {
    let mut objects = vec![
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Count 1/Kids [3 0 R]>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox [0 0 64 64]/Resources <</XObject <</I 5 0 R>>>>/Contents 4 0 R>>".to_vec(),
        stream("", content.as_bytes()),
    ];
    objects.extend(images.iter().map(Image::object));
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

fn page(content: &str, images: &[Image<'_>]) -> Bitmap {
    document(content, images)
        .render(0, 1., &RenderOptions::default(), None)
        .unwrap()
}

/// Compare without printing every pixel on failure.
fn same(a: &Bitmap, b: &Bitmap) -> bool {
    a == b
}

#[test]
fn rgb_samples_are_averaged_in_place() {
    let source = pattern(WIDTH, HEIGHT, 3);
    let (large, small) = (deflate(&source), deflate(&halve(&source, WIDTH, HEIGHT, 3)));
    let (w, h) = (WIDTH.div_ceil(2), HEIGHT.div_ceil(2));
    for (content, extra) in [
        (PLACED, ""),
        (PLACED, "/Interpolate true"),
        (PLACED, "/Decode [1 0 0 1 .2 .8]"),
        ("q 40 20 -15 30 18 6 cm /I Do Q", ""),
        ("q -58 0 0 -60 61 62 cm /I Do Q", ""),
    ] {
        assert!(
            same(
                &page(content, &[rgb(WIDTH, HEIGHT, &large, extra)]),
                &page(content, &[rgb(w, h, &small, extra)])
            ),
            "{content} {extra}"
        );
    }
}

#[test]
fn other_sources_and_larger_views_keep_every_sample() {
    let source = pattern(WIDTH, HEIGHT, 3);
    let (large, small) = (deflate(&source), deflate(&halve(&source, WIDTH, HEIGHT, 3)));
    let (w, h) = (WIDTH.div_ceil(2), HEIGHT.div_ceil(2));
    // Predictor parameters, even defaults, and color keys use the full grid.
    for extra in ["/DecodeParms <<>>", "/Mask [0 0 0 0 0 0]"] {
        assert!(
            !same(
                &page(PLACED, &[rgb(WIDTH, HEIGHT, &large, extra)]),
                &page(PLACED, &[rgb(w, h, &small, "")])
            ),
            "{extra}"
        );
    }
    // The placed size decides, not the part of it that the page shows.
    for (side, averaged) in [(1024, true), (1025, false)] {
        let content = format!("q {side} 0 0 {side} -300 -400 cm /I Do Q");
        assert_eq!(
            page(&content, &[rgb(WIDTH, HEIGHT, &large, "")])
                == page(&content, &[rgb(w, h, &small, "")]),
            averaged,
            "{side}"
        );
    }
}

#[test]
fn the_sample_threshold_is_exact_and_excludes_gray_images() {
    for (height, channels, averaged) in [(4096, 3, true), (4095, 3, false), (4096, 1, false)] {
        let source = pattern(2048, height, channels);
        let make = if channels == 1 { gray } else { rgb };
        let (large, small) = (
            deflate(&source),
            deflate(&halve(&source, 2048, height, channels)),
        );
        assert_eq!(
            page(PLACED, &[make(2048, height, &large, "")])
                == page(PLACED, &[make(1024, height.div_ceil(2), &small, "")]),
            averaged,
            "{height} rows of {channels}"
        );
    }
}

#[test]
fn soft_masks_are_averaged_on_their_own_grid() {
    let source = pattern(WIDTH, HEIGHT, 1);
    let (large, small) = (deflate(&source), deflate(&halve(&source, WIDTH, HEIGHT, 1)));
    let (w, h) = (WIDTH.div_ceil(2), HEIGHT.div_ceil(2));
    let dot = deflate(&[200, 40, 10]);
    for extra in ["", "/Decode [1 0]", "/Interpolate true"] {
        let view = |mask| page(PLACED, &[rgb(1, 1, &dot, "/SMask 6 0 R"), mask]);
        assert!(
            same(
                &view(gray(WIDTH, HEIGHT, &large, extra)),
                &view(gray(w, h, &small, extra))
            ),
            "{extra}"
        );
    }
    // The mask replaces a color key, which would otherwise hide the image.
    let color = deflate(&vec![90; WIDTH * HEIGHT * 3]);
    let view = |extra: &str| {
        let image = rgb(WIDTH, HEIGHT, &color, extra);
        page(PLACED, &[image, gray(w, h, &small, "")])
    };
    assert!(same(
        &view("/SMask 6 0 R/Mask [90 90 90 90 90 90]"),
        &view("/SMask 6 0 R")
    ));
}

#[test]
fn matte_removal_uses_corresponding_source_samples() {
    // Premultiplied columns: color 200 at alpha 255 beside color 0 at alpha 0.
    // Averaging first would halve the restored color.
    let mask: Vec<u8> = (0..WIDTH * HEIGHT)
        .map(|i| {
            if (i % WIDTH).is_multiple_of(2) {
                255
            } else {
                0
            }
        })
        .collect();
    let color: Vec<u8> = mask
        .iter()
        .flat_map(|&a| [if a == 0 { 0 } else { 200 }; 3])
        .collect();
    let (color, mask) = (deflate(&color), deflate(&mask));
    let render = |image, matte| {
        page(
            PLACED,
            &[
                rgb(WIDTH, HEIGHT, &color, image),
                gray(WIDTH, HEIGHT, &mask, matte),
            ],
        )
    };
    let matte = render("/SMask 6 0 R", "/Matte [0 0 0]");
    // Explicit parameters always keep the full grid of both layers.
    let full = render(
        "/SMask 6 0 R/DecodeParms <<>>",
        "/Matte [0 0 0]/DecodeParms <<>>",
    );
    assert!(same(&matte, &full));
    // Without a Matte, both layers are averaged.
    assert!(!same(&matte, &render("/SMask 6 0 R", "")));
}

#[test]
fn tiles_match_the_page() {
    let source = deflate(&pattern(WIDTH, HEIGHT, 3));
    let doc = document(PLACED, &[rgb(WIDTH, HEIGHT, &source, "")]);
    let options = RenderOptions::default();
    let whole = doc.render(0, 2., &options, None).unwrap();
    let tile = TileRect {
        x: 37,
        y: 51,
        width: 40,
        height: 30,
    };
    let part = doc.render_tile(0, 2., tile, &options, None).unwrap();
    for y in 0..tile.height {
        for x in 0..tile.width {
            assert_eq!(
                part.pixel_rgba(x, y),
                whole.pixel_rgba(x + tile.x, y + tile.y),
                "({x}, {y})"
            );
        }
    }
}

#[test]
fn padded_rasters_still_draw_and_wrong_lengths_fail() {
    let mut source = pattern(WIDTH, HEIGHT, 3);
    let clean = deflate(&source);
    let render = |data: &[u8]| {
        document(PLACED, &[rgb(WIDTH, HEIGHT, data, "")]).render(
            0,
            1.,
            &RenderOptions::default(),
            None,
        )
    };
    let expected = render(&clean).unwrap();
    // An end-of-line counted in /Length does not change the reduction.
    let padded = render(&[clean.as_slice(), b"\r\n"].concat()).unwrap();
    assert!(same(&padded, &expected));
    let row = WIDTH * 3;
    assert_eq!(
        render(&deflate(&source[..source.len() - row]))
            .unwrap_err()
            .status,
        Status::Format
    );
    // Zero padding to 48 bytes is valid at every view size.
    source.resize(source.len().next_multiple_of(48), 0);
    assert!(render(&deflate(&source)).is_ok());
    source.resize(source.len() + row, 0);
    assert_eq!(
        render(&deflate(&source)).unwrap_err().status,
        Status::Format
    );
}

#[test]
fn cancellation_interrupts_the_preview() {
    let source = deflate(&vec![90; WIDTH * HEIGHT * 3]);
    let doc = document(PLACED, &[rgb(WIDTH, HEIGHT, &source, "")]);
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
    // A cancelled reduction never falls back to the full decoder.
    assert!(calls.get() < HEIGHT as u32);
}
