// SPDX-License-Identifier: MIT

//! Regression tests for PDF tiling pattern single-cell rasterization,
//! overlapping cells, subpixel stroke preservation inside pattern cells,
//! tile crop invariance, and invalid pattern rejection.

use exreader_core::bitmap::Bitmap;
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Dictionary, Document, Object, Stream, dictionary};

fn build_pdf(
    width: f64,
    height: f64,
    content: &[u8],
    patterns: Vec<(&str, Stream)>,
    extra_resources: Dictionary,
) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut pat_dict = Dictionary::new();
    for (name, stream) in patterns {
        let id = doc.add_object(stream);
        pat_dict.set(name, id);
    }
    let mut resources = extra_resources;
    resources.set("Pattern", pat_dict);
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
        "Resources" => resources,
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1i64,
        }
        .into(),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn render(bytes: &[u8], scale: f64, tile: Option<TileRect>) -> Bitmap {
    let doc = PdfDocument::open_memory(bytes, &PdfOpenOptions::default(), None).unwrap();
    let opts = RenderOptions::default();
    match tile {
        Some(rect) => doc.render_tile(0, scale, rect, &opts, None).unwrap(),
        None => doc.render(0, scale, &opts, None).unwrap(),
    }
}

fn render_status(bytes: &[u8]) -> Status {
    let doc = PdfDocument::open_memory(bytes, &PdfOpenOptions::default(), None).unwrap();
    doc.render(0, 1.0, &RenderOptions::default(), None)
        .unwrap_err()
        .status
}

#[test]
fn small_stencil_tiling_pattern_is_seamless_and_tile_invariant() {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    // 8x8 1-bit stipple mask (checkerboard-like dots, 25% black).
    let mask_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 8i64,
            "Height" => 8i64,
            "BitsPerComponent" => 1i64,
            "ImageMask" => true,
        },
        vec![0x77, 0xff, 0xdd, 0xff, 0x77, 0xff, 0xdd, 0xff],
    ));
    let pat_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1i64,
            "PaintType" => 1i64,
            "TilingType" => 1i64,
            "BBox" => vec![0.into(), 0.into(), 1.into(), 1.into()],
            "XStep" => 1.0,
            "YStep" => 1.0,
            "Matrix" => vec![1.92.into(), 0.into(), 0.into(), (-1.92).into(), (-4.56).into(), 13.5.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Im1" => mask_id },
            },
        },
        b"1 1 1 rg 0 0 1 1 re f 0 0 0 rg q 1 0 0 -1 0 1 cm /Im1 Do Q".to_vec(),
    ));
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        b"/Pattern cs /P0 scn 4 4 56 56 re f".to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 64.into(), 64.into()],
        "Resources" => dictionary! {
            "Pattern" => dictionary! { "P0" => pat_id },
        },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1i64,
        }
        .into(),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    let full = render(&bytes, 1.075, None);
    let crop = TileRect {
        x: 13,
        y: 17,
        width: 29,
        height: 25,
    };
    let sub = render(&bytes, 1.075, Some(crop));

    let mut non_white = 0usize;
    for y in 0..crop.height {
        for x in 0..crop.width {
            let p = sub.pixel_rgba(x, y).unwrap();
            assert_eq!(p, full.pixel_rgba(x + crop.x, y + crop.y).unwrap());
            if p[0] < 250 {
                non_white += 1;
            }
        }
    }
    assert!(
        non_white > 100,
        "expected stippled pattern ink across interior, got {non_white}"
    );
}

#[test]
fn indexed_bilevel_tiling_pattern_is_tile_invariant() {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    // 32x32 1-bit Indexed vertical stripes (alternating 2px white / 2px blue).
    let mut rows = Vec::with_capacity(32 * 4);
    for _ in 0..32 {
        rows.extend_from_slice(&[0x33, 0x33, 0x33, 0x33]);
    }
    let img_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 32i64,
            "Height" => 32i64,
            "BitsPerComponent" => 1i64,
            "Interpolate" => false,
            "ColorSpace" => vec![
                Object::Name(b"Indexed".to_vec()),
                Object::Name(b"DeviceRGB".to_vec()),
                Object::Integer(1),
                Object::string_literal(vec![0xff, 0xff, 0xff, 0x1f, 0x49, 0x7d]),
            ],
        },
        rows,
    ));
    let pat_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1i64,
            "PaintType" => 1i64,
            "TilingType" => 2i64,
            "BBox" => vec![0.into(), 0.into(), 32.into(), 32.into()],
            "XStep" => 32.0,
            "YStep" => 32.0,
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Im0" => img_id },
            },
        },
        b"q 32 0 0 32 0 0 cm /Im0 Do Q".to_vec(),
    ));
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        b"/Pattern cs /P0 scn 0 0 64 64 re f".to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 64.into(), 64.into()],
        "Resources" => dictionary! {
            "Pattern" => dictionary! { "P0" => pat_id },
        },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1i64,
        }
        .into(),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    let full = render(&bytes, 1.075, None);
    let crop = TileRect {
        x: 11,
        y: 9,
        width: 31,
        height: 31,
    };
    let sub = render(&bytes, 1.075, Some(crop));
    let mut tinted = 0usize;
    for y in 0..crop.height {
        for x in 0..crop.width {
            let p = sub.pixel_rgba(x, y).unwrap();
            assert_eq!(p, full.pixel_rgba(x + crop.x, y + crop.y).unwrap());
            if p[2] > p[0] {
                tinted += 1;
            }
        }
    }
    assert!(tinted > 200, "expected blue stripe ink, got {tinted}");
}

#[test]
fn overlapping_tiling_cells_and_subpixel_cell_strokes_preserve_coverage() {
    // Pattern P0: overlapping cells (BBox 48x48, Step 12x12) with blue dots.
    let pat_overlap = Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1i64,
            "PaintType" => 1i64,
            "TilingType" => 3i64,
            "BBox" => vec![0.into(), 0.into(), 48.into(), 48.into()],
            "XStep" => 12.0,
            "YStep" => 12.0,
            "Matrix" => vec![0.25.into(), 0.into(), 0.into(), (-0.25).into(), 0.into(), 64.into()],
            "Resources" => dictionary! {},
        },
        b"0 0 1 rg 0 0 6 6 re 6 6 6 6 re f".to_vec(),
    );
    // Pattern P1: BBox 72x72 scaled by 0.2 -> 15x15 cell, 1 w stroke is 0.2 px
    // wide inside the cell and must NOT be promoted to a 1px device hairline.
    let pat_hatch = Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1i64,
            "PaintType" => 1i64,
            "TilingType" => 1i64,
            "BBox" => vec![0.into(), 0.into(), 72.into(), 72.into()],
            "XStep" => 72.0,
            "YStep" => 72.0,
            "Matrix" => vec![0.2.into(), 0.into(), 0.into(), 0.2.into(), 0.into(), 0.into()],
            "Resources" => dictionary! {},
        },
        b"1 1 1 rg 0 0 72 72 re f 0 0 0 RG 1 w 0 36 m 72 36 l S".to_vec(),
    );
    let content = b"q /Pattern cs /P0 scn 0 0 32 64 re f Q \
                    q /Pattern cs /P1 scn 32 0 32 64 re f Q \
                    q 0 0 0 RG 0.2 w 32 10.5 m 64 10.5 l S Q";
    let bytes = build_pdf(
        64.0,
        64.0,
        content,
        vec![("P0", pat_overlap), ("P1", pat_hatch)],
        dictionary! {},
    );
    let full = render(&bytes, 1.0, None);
    let crop = TileRect {
        x: 5,
        y: 7,
        width: 24,
        height: 24,
    };
    let sub = render(&bytes, 1.0, Some(crop));
    for y in 0..crop.height {
        for x in 0..crop.width {
            assert_eq!(
                sub.pixel_rgba(x, y).unwrap(),
                full.pixel_rgba(x + crop.x, y + crop.y).unwrap()
            );
        }
    }
    // Left half must contain blue dots from the overlapping cell pattern.
    let blue_pixels = (0..64)
        .flat_map(|y| (0..32).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let p = full.pixel_rgba(x, y).unwrap();
            p[2] > 200 && p[0] < 100
        })
        .count();
    assert!(
        blue_pixels > 50,
        "expected overlapping pattern blue pixels, got {blue_pixels}"
    );

    // Right half interior (away from the direct page line at y=54):
    // the 0.2px stroke inside P1 must stay light gray (min channel > 150),
    // not a solid 0-black 1px hairline.
    let hatch_min = (4..48)
        .map(|y| full.pixel_rgba(48, y).unwrap()[0])
        .min()
        .unwrap();
    assert!(
        (160..255).contains(&hatch_min),
        "expected subpixel hatch stroke inside pattern cell to remain light gray, got min={hatch_min}"
    );

    // The direct page stroke at y = 64 - 10 = 54 has 0.2 w on the page bitmap,
    // so it IS promoted to a 1px hairline (dark pixel <= 16).
    let page_line_min = (52..=55)
        .map(|y| full.pixel_rgba(48, y).unwrap()[0])
        .min()
        .unwrap();
    assert!(
        page_line_min <= 16,
        "expected direct page subpixel stroke to promote to hairline, got min={page_line_min}"
    );
}

#[test]
fn invalid_tiling_patterns_are_rejected() {
    // 1. PaintType mismatch: colored /Pattern space with PaintType 2.
    let bad_paint_type = Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1i64,
            "PaintType" => 2i64,
            "TilingType" => 1i64,
            "BBox" => vec![0.into(), 0.into(), 8.into(), 8.into()],
            "XStep" => 8.0,
            "YStep" => 8.0,
            "Resources" => dictionary! {},
        },
        b"0 0 8 8 re f".to_vec(),
    );
    let bytes = build_pdf(
        16.0,
        16.0,
        b"/Pattern cs /P0 scn 0 0 16 16 re f",
        vec![("P0", bad_paint_type)],
        dictionary! {},
    );
    assert_eq!(render_status(&bytes), Status::Format);

    // 2. Invalid TilingType (must be 1, 2, or 3).
    let bad_tiling_type = Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1i64,
            "PaintType" => 1i64,
            "TilingType" => 4i64,
            "BBox" => vec![0.into(), 0.into(), 8.into(), 8.into()],
            "XStep" => 8.0,
            "YStep" => 8.0,
            "Resources" => dictionary! {},
        },
        b"0 0 8 8 re f".to_vec(),
    );
    let bytes = build_pdf(
        16.0,
        16.0,
        b"/Pattern cs /P0 scn 0 0 16 16 re f",
        vec![("P0", bad_tiling_type)],
        dictionary! {},
    );
    assert_eq!(render_status(&bytes), Status::Format);

    // 3. Excessive opaque overlap (> 256 copies).
    let huge_overlap = Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1i64,
            "PaintType" => 1i64,
            "TilingType" => 1i64,
            "BBox" => vec![0.into(), 0.into(), 32.into(), 32.into()],
            "XStep" => 1.0,
            "YStep" => 1.0,
            "Resources" => dictionary! {},
        },
        b"0 0 0 rg 0 0 32 32 re f".to_vec(),
    );
    let bytes = build_pdf(
        32.0,
        32.0,
        b"/Pattern cs /P0 scn 0 0 32 32 re f",
        vec![("P0", huge_overlap)],
        dictionary! {},
    );
    assert_eq!(render_status(&bytes), Status::Limit);
}

#[test]
fn uncolored_tiling_pattern_tints_fill_and_stroke_and_group_hairline_uses_polygon_coverage() {
    // Uncolored tiling pattern (PaintType 2) with 4x4 square in an 8x8 cell.
    let pat = Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1i64,
            "PaintType" => 2i64,
            "TilingType" => 1i64,
            "BBox" => vec![0.into(), 0.into(), 8.into(), 8.into()],
            "XStep" => 8.0,
            "YStep" => 8.0,
            "Resources" => dictionary! {},
        },
        b"0 0 4 4 re f".to_vec(),
    );
    // Non-isolated transparency group Form drawing a 45-degree hairline
    // (16, 4) -> (30, 18): inside a non-isolated group, C uses 1px polygon
    // coverage (~1.414x wider vertically) rather than Wu hairline (1.0 px/col).
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let pat_id = doc.add_object(pat);
    let form_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1i64,
            "BBox" => vec![0.into(), 0.into(), 32.into(), 32.into()],
            "Group" => dictionary! {
                "Type" => "Group",
                "S" => "Transparency",
                "CS" => "DeviceRGB",
            },
            "Resources" => dictionary! {},
        },
        b"0 0 0 RG 0.2 w 16 4 m 30 18 l S".to_vec(),
    ));
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        b"/PRGB cs 1 0 0 /P0 scn 0 0 16 16 re f \
          /PRGB CS 0 1 0 /P0 SCN 4 w 0 24 m 16 24 l S \
          /Fm0 Do"
            .to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 32.into(), 32.into()],
        "Resources" => dictionary! {
            "ColorSpace" => dictionary! {
                "PRGB" => vec![Object::Name(b"Pattern".to_vec()), Object::Name(b"DeviceRGB".to_vec())],
            },
            "Pattern" => dictionary! { "P0" => pat_id },
            "XObject" => dictionary! { "Fm0" => form_id },
        },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1i64,
        }
        .into(),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    let img = render(&bytes, 1.0, None);
    // Uncolored fill pattern tinted red in bottom-left quadrant (device y 16..32, x 0..16).
    let red_pixels = (16..32)
        .flat_map(|y| (0..16).map(move |x| (x, y)))
        .filter(|&(x, y)| img.pixel_rgba(x, y) == Some([255, 0, 0, 255]))
        .count();
    assert!(
        red_pixels > 40,
        "expected red uncolored fill pattern pixels, got {red_pixels}"
    );
    // Uncolored stroke pattern tinted green along y = 32 - 24 = 8.
    let green_pixels = (6..10)
        .flat_map(|y| (0..16).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let p = img.pixel_rgba(x, y).unwrap();
            p[1] > 200 && p[0] < 100
        })
        .count();
    assert!(
        green_pixels > 8,
        "expected green uncolored stroke pattern pixels, got {green_pixels}"
    );
    // Inside the non-isolated transparency group, the 45-degree hairline uses
    // 1px polygon coverage (~14 * sqrt(2) ~= 19.8 px of ink) instead of Wu
    // hairline coverage (~14.0 px of ink).
    let diag_ink: f64 = (12..30)
        .flat_map(|y| (16..32).map(move |x| (x, y)))
        .map(|(x, y)| f64::from(255 - img.pixel_rgba(x, y).unwrap()[0]) / 255.0)
        .sum();
    assert!(
        diag_ink > 17.5,
        "expected polygon stroke ink (~19.8 px) inside non-isolated group, got {diag_ink:.2}"
    );
}
