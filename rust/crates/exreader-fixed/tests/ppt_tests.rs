// SPDX-License-Identifier: MIT

//! Legacy PPT regression tests driven by the repository's fixtures.

use std::path::{Path, PathBuf};

use exreader_core::error::{Control, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_fixed::PptDocument;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
}

fn fixture(rel: &str) -> Vec<u8> {
    std::fs::read(fixtures().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn render(doc: &PptDocument, page: usize, scale: f64) -> exreader_core::bitmap::Bitmap {
    doc.render(page, scale, &RenderOptions::default(), None)
        .unwrap_or_else(|e| panic!("render page {page}: {e}"))
}

fn rgb(bitmap: &exreader_core::bitmap::Bitmap, x: u32, y: u32) -> (u8, u8, u8) {
    let at = (y * bitmap.stride + x * bitmap.channels) as usize;
    (
        bitmap.pixels[at],
        bitmap.pixels[at + 1],
        bitmap.pixels[at + 2],
    )
}

fn has_ink(bitmap: &exreader_core::bitmap::Bitmap) -> bool {
    bitmap
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[0] != 255 || pixel[1] != 255 || pixel[2] != 255)
}

fn mask_pixels(
    bitmap: &exreader_core::bitmap::Bitmap,
    rect: Option<(u32, u32, u32, u32)>,
    rgb_filter: Option<(u8, u8, u8)>,
) -> Vec<(u32, u32)> {
    let (left, top, right, bottom) = rect.unwrap_or((0, 0, bitmap.width, bitmap.height));
    let mut pixels = Vec::new();
    for y in top..bottom.min(bitmap.height) {
        for x in left..right.min(bitmap.width) {
            let pixel = rgb(bitmap, x, y);
            let dark = pixel.0.min(pixel.1).min(pixel.2) < 245;
            let matches = rgb_filter.is_none_or(|color| {
                (i16::from(pixel.0) - i16::from(color.0)).abs() <= 2
                    && (i16::from(pixel.1) - i16::from(color.1)).abs() <= 2
                    && (i16::from(pixel.2) - i16::from(color.2)).abs() <= 2
            });
            if dark && matches {
                pixels.push((x, y));
            }
        }
    }
    pixels
}

fn bbox(pixels: &[(u32, u32)]) -> (u32, u32, u32, u32) {
    let mut left = u32::MAX;
    let mut top = u32::MAX;
    let mut right = 0;
    let mut bottom = 0;
    for &(x, y) in pixels {
        left = left.min(x);
        top = top.min(y);
        right = right.max(x + 1);
        bottom = bottom.max(y + 1);
    }
    (left, top, right, bottom)
}

fn bands(bitmap: &exreader_core::bitmap::Bitmap) -> Vec<(u32, u32)> {
    let mut rows: Vec<u32> = mask_pixels(bitmap, None, None)
        .into_iter()
        .map(|(_, y)| y)
        .collect();
    rows.sort_unstable();
    rows.dedup();
    let mut bands: Vec<(u32, u32)> = Vec::new();
    for y in rows {
        match bands.last_mut() {
            Some((_, end)) if y <= *end => *end = y + 1,
            _ => bands.push((y, y + 1)),
        }
    }
    bands
}

#[test]
fn legacy_manifest_and_malformed_headers() {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fixture("ppt-legacy/manifest.json")).expect("manifest");
    for entry in manifest["fixtures"].as_array().expect("fixtures") {
        let file = entry["file"].as_str().expect("file");
        let pages = entry["pages"].as_u64().expect("pages") as usize;
        let path = fixtures().join("ppt-legacy").join(file);
        let doc = PptDocument::open_path(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(doc.page_count(), pages, "{file}");
        if pages > 0 {
            let page = doc.page_at(0).expect("page");
            assert_eq!(page.geometry.bounds, [0.0, 0.0, 720.0, 540.0], "{file}");
            let bitmap = render(&doc, 0, 1.0);
            assert_eq!((bitmap.width, bitmap.height), (720, 540));
        }
    }
    for bad in [
        "ppt-real/bad-header/bad-header.ppt",
        "ppt-real/bad-truncated/bad-truncated.ppt",
    ] {
        let err = PptDocument::open_memory(&fixture(bad)).err().expect(bad);
        assert_eq!(err.status, Status::Format, "{bad}: {err}");
    }
    assert_eq!(
        PptDocument::open_memory(&fixture("ppt-legacy/slides-0.ppt"))
            .expect("zero slides")
            .page_count(),
        0
    );
}

#[test]
fn legacy_shapes_manifest_samples() {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fixture("ppt-shapes/manifest.json")).expect("manifest");
    for entry in manifest["fixtures"].as_array().expect("fixtures") {
        let file = entry["file"].as_str().expect("file");
        let doc = PptDocument::open_memory(&fixture(&format!("ppt-shapes/{file}")))
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let bitmap = render(&doc, 0, 1.0);
        for sample in entry["samples"].as_array().expect("samples") {
            let x = sample["xy_pt"][0].as_f64().expect("x") as u32;
            let y = sample["xy_pt"][1].as_f64().expect("y") as u32;
            let c = sample["rgb"].as_array().expect("rgb");
            let expected = (
                c[0].as_u64().expect("r") as u8,
                c[1].as_u64().expect("g") as u8,
                c[2].as_u64().expect("b") as u8,
            );
            let actual = rgb(&bitmap, x, y);
            let delta = (i16::from(actual.0) - i16::from(expected.0))
                .abs()
                .max((i16::from(actual.1) - i16::from(expected.1)).abs())
                .max((i16::from(actual.2) - i16::from(expected.2)).abs());
            assert!(
                delta <= 3,
                "{file} sample {} at ({x},{y}): {actual:?} != {expected:?}",
                sample["name"]
            );
        }
    }
}

#[test]
fn legacy_fills_and_blocks() {
    let doc = PptDocument::open_memory(&fixture("ppt-fills/png.ppt")).expect("png.ppt");
    let bitmap = render(&doc, 0, 1.0);
    let gradient = PptDocument::open_memory(&fixture("ppt-fills/gradient.ppt")).expect("gradient");
    let gbitmap = render(&gradient, 0, 1.0);
    // A 400-point stretch of the legacy 256-texel red-to-blue ramp
    // repeats the endpoint colors and samples the same steps in reverse.
    for (offset, blue) in [0, 0, 1, 2, 2, 3].into_iter().enumerate() {
        assert_eq!(
            rgb(&gbitmap, 80 + offset as u32, 130),
            (255 - blue, 0, blue)
        );
        assert_eq!(
            rgb(&gbitmap, 479 - offset as u32, 130),
            (blue, 0, 255 - blue)
        );
    }
    let left = rgb(&gbitmap, 81, 130);
    assert!(left.0 >= 253 && left.2 <= 2, "{left:?}");
    let right = rgb(&gbitmap, 478, 130);
    assert!(right.0 <= 2 && right.2 >= 253, "{right:?}");
    assert_eq!(rgb(&bitmap, 130, 105), (0, 255, 0));
}

#[test]
fn legacy_tables_fixtures() {
    for (file, colors) in [
        (
            "ppt-tables/plain.ppt",
            [
                (17, 34, 51),
                (68, 85, 102),
                (119, 136, 153),
                (170, 187, 204),
            ],
        ),
        (
            "ppt-tables/merge.ppt",
            [
                (17, 34, 51),
                (68, 85, 102),
                (119, 136, 153),
                (170, 187, 204),
            ],
        ),
    ] {
        let doc =
            PptDocument::open_memory(&fixture(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        let bitmap = render(&doc, 0, 1.0);
        let boxes = [
            (60, 80, 240, 170),
            (240, 80, 420, 170),
            (60, 170, 240, 260),
            (240, 170, 420, 260),
        ];
        if file.ends_with("plain.ppt") {
            let border = (160, 64, 32);
            let vertical = (235..246)
                .filter(|&x| rgb(&bitmap, x, 110) == border)
                .count();
            let horizontal = (165..176)
                .filter(|&y| rgb(&bitmap, 100, y) == border)
                .count();
            assert!((2..=4).contains(&vertical), "vertical border={vertical}");
            assert!(
                (2..=4).contains(&horizontal),
                "horizontal border={horizontal}"
            );
            for index in [0usize, 3] {
                let (left, top, right, bottom) = boxes[index];
                let ink = mask_pixels(
                    &bitmap,
                    Some((left + 4, top + 4, right - 4, bottom - 4)),
                    None,
                );
                assert!(!ink.is_empty(), "cell {index} text ink");
                let (x0, y0, x1, y1) = bbox(&ink);
                assert!(x0 >= left && y0 >= top && x1 <= right && y1 <= bottom);
            }
            for index in [1usize, 2] {
                let (left, top, right, bottom) = boxes[index];
                let color = colors[index];
                let changed = mask_pixels(
                    &bitmap,
                    Some((left + 4, top + 4, right - 4, bottom - 4)),
                    None,
                )
                .into_iter()
                .filter(|&(x, y)| {
                    let p = rgb(&bitmap, x, y);
                    p.0.abs_diff(color.0)
                        .max(p.1.abs_diff(color.1))
                        .max(p.2.abs_diff(color.2))
                        > 5
                })
                .count();
                assert_eq!(changed, 0, "cell {index} should be empty");
            }
        } else {
            let border = (160, 64, 32);
            assert!(
                !(85..165).any(|y| rgb(&bitmap, 240, y) == border),
                "merged divider"
            );
            assert!(
                (180..250).any(|y| rgb(&bitmap, 240, y) == border),
                "bottom divider"
            );
        }
        for (index, ((left, top, right, bottom), color)) in
            boxes.into_iter().zip(colors).enumerate()
        {
            if file.ends_with("merge.ppt") && index == 1 {
                assert!(
                    !bitmap
                        .pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[..3] == [68, 85, 102])
                );
                continue;
            }
            let mut found = false;
            for y in top + 4..bottom - 4 {
                for x in left + 4..right - 4 {
                    if rgb(&bitmap, x, y) == color {
                        found = true;
                        break;
                    }
                }
                if found {
                    break;
                }
            }
            assert!(found, "{file} cell {index} color {color:?} missing");
        }
    }
}

#[test]
fn legacy_text_basic_and_cancellation() {
    let hello = PptDocument::open_memory(&fixture("ppt-text/hello.ppt")).expect("hello.ppt");
    let bitmap = render(&hello, 0, 1.0);
    assert!(has_ink(&bitmap));
    let mut min_x = u32::MAX;
    let mut max_x = 0;
    for y in 0..bitmap.height {
        for x in 0..bitmap.width {
            if rgb(&bitmap, x, y) != (255, 255, 255) {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
            }
        }
    }
    let center = u32::midpoint(min_x, max_x);
    assert!(center.abs_diff(240) <= 3, "center={center}");

    for name in [
        "size12",
        "size24",
        "size48",
        "bold",
        "regular",
        "bullets",
        "align-l",
        "align-ctr",
        "align-r",
        "cjk",
    ] {
        let doc = PptDocument::open_memory(&fixture(&format!("ppt-text/{name}.ppt")))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let bitmap = render(&doc, 0, 1.0);
        assert!(has_ink(&bitmap), "{name} should contain ink");
    }
    let cancel = || true;
    let control = Control::with_cancel(&cancel);
    let doc = PptDocument::open_memory(&fixture("ppt-text/hello.ppt")).expect("hello");
    assert_eq!(
        doc.render(0, 1.0, &RenderOptions::default(), Some(&control))
            .expect_err("cancelled")
            .status,
        Status::Cancelled
    );
}

#[test]
fn legacy_text_metrics_and_alignment() {
    let heights: Vec<u32> = ["size12", "size24", "size48"]
        .into_iter()
        .map(|name| {
            let doc =
                PptDocument::open_memory(&fixture(&format!("ppt-text/{name}.ppt"))).expect(name);
            let bitmap = render(&doc, 0, 4.0);
            let pixels = mask_pixels(&bitmap, None, None);
            let (_, top, _, bottom) = bbox(&pixels);
            bottom - top
        })
        .collect();
    assert!(heights[0] > 0, "{heights:?}");
    assert!(
        (f64::from(heights[1]) / f64::from(heights[0]) - 2.0).abs() <= 0.2,
        "{heights:?}"
    );
    assert!(
        (f64::from(heights[2]) / f64::from(heights[0]) - 4.0).abs() <= 0.4,
        "{heights:?}"
    );

    let regular = PptDocument::open_memory(&fixture("ppt-text/regular.ppt")).expect("regular");
    let bold = PptDocument::open_memory(&fixture("ppt-text/bold.ppt")).expect("bold");
    let regular_pixels = mask_pixels(&render(&regular, 0, 4.0), None, None);
    let bold_pixels = mask_pixels(&render(&bold, 0, 4.0), None, None);
    assert!(
        bold_pixels.len() as f64 > regular_pixels.len() as f64 * 1.1,
        "regular={} bold={}",
        regular_pixels.len(),
        bold_pixels.len()
    );

    let boxes: Vec<(u32, u32, u32, u32)> = ["align-l", "align-ctr", "align-r"]
        .into_iter()
        .map(|name| {
            let doc =
                PptDocument::open_memory(&fixture(&format!("ppt-text/{name}.ppt"))).expect(name);
            let bitmap = render(&doc, 0, 1.0);
            bbox(&mask_pixels(&bitmap, None, None))
        })
        .collect();
    assert!(
        boxes[0].0 < boxes[1].0 && boxes[1].0 < boxes[2].0,
        "{boxes:?}"
    );
    assert!((boxes[1].0 + boxes[1].2).abs_diff(480) <= 4, "{boxes:?}");
    assert!(boxes[2].2.abs_diff(430) <= 2, "{boxes:?}");

    let runs = PptDocument::open_memory(&fixture("ppt-text/runs.ppt")).expect("runs");
    let runs_bitmap = render(&runs, 0, 2.0);
    let red = bbox(&mask_pixels(&runs_bitmap, None, Some((255, 0, 0))));
    let green = bbox(&mask_pixels(&runs_bitmap, None, Some((0, 170, 0))));
    let blue = bbox(&mask_pixels(&runs_bitmap, None, Some((0, 0, 255))));
    assert!(
        red.0 < green.0 && green.0 < blue.0,
        "{red:?} {green:?} {blue:?}"
    );
    assert!(blue.3 - blue.1 > red.3 - red.1);

    let wrap = PptDocument::open_memory(&fixture("ppt-text/wrap.ppt")).expect("wrap");
    let wrap_bitmap = render(&wrap, 0, 1.0);
    let wrap_bands = bands(&wrap_bitmap);
    assert!(wrap_bands.len() > 1, "{wrap_bands:?}");
    for (top, bottom) in wrap_bands {
        let (left, _, right, _) = bbox(&mask_pixels(
            &wrap_bitmap,
            Some((0, top, wrap_bitmap.width, bottom)),
            None,
        ));
        assert!(
            right - left <= 182,
            "width={} line={top}..{bottom}",
            right - left
        );
    }

    let spacing = PptDocument::open_memory(&fixture("ppt-text/spacing.ppt")).expect("spacing");
    let spacing_bitmap = render(&spacing, 0, 1.0);
    let rows = bands(&spacing_bitmap);
    assert_eq!(rows.len(), 3, "{rows:?}");
    for pair in rows.windows(2) {
        assert!(
            (i64::from(pair[1].0) - i64::from(pair[0].0) - 52).abs() <= 2,
            "{rows:?}"
        );
    }
}

#[test]
fn legacy_text_bullets_and_cjk() {
    let bullets = PptDocument::open_memory(&fixture("ppt-text/bullets.ppt")).expect("bullets");
    let bullet_bitmap = render(&bullets, 0, 4.0);
    let bullet_bands = bands(&bullet_bitmap);
    assert_eq!(bullet_bands.len(), 3, "{bullet_bands:?}");
    let dot = PptDocument::open_memory(&fixture("ppt-text/dot.ppt")).expect("dot");
    let dot_bitmap = render(&dot, 0, 4.0);
    let dot_pixels = mask_pixels(&dot_bitmap, None, None);
    let (dx, dy, _, _) = bbox(&dot_pixels);
    let expected: std::collections::HashSet<(i64, i64)> = dot_pixels
        .iter()
        .map(|&(x, y)| (i64::from(x) - i64::from(dx), i64::from(y) - i64::from(dy)))
        .collect();
    for (top, bottom) in bullet_bands {
        let pixels = mask_pixels(&bullet_bitmap, Some((0, top, 300, bottom)), None);
        let (left, pixel_top, _, _) = bbox(&pixels);
        let actual: std::collections::HashSet<(i64, i64)> = pixels
            .iter()
            .map(|&(x, y)| {
                (
                    i64::from(x) - i64::from(left),
                    i64::from(y) - i64::from(pixel_top),
                )
            })
            .collect();
        let score = (-1..=1)
            .flat_map(|ox| (-1..=1).map(move |oy| (ox, oy)))
            .map(|(ox, oy)| {
                let shifted: std::collections::HashSet<(i64, i64)> =
                    expected.iter().map(|&(x, y)| (x + ox, y + oy)).collect();
                let intersection = actual.intersection(&shifted).count();
                let union = actual.union(&shifted).count();
                intersection as f64 / union.max(1) as f64
            })
            .fold(0.0, f64::max);
        assert!(score >= 0.9, "bullet IoU={score}");
    }

    let cjk = PptDocument::open_memory(&fixture("ppt-text/cjk.ppt")).expect("cjk");
    let cjk_bitmap = render(&cjk, 0, 2.0);
    let pixels = mask_pixels(&cjk_bitmap, None, None);
    assert!(pixels.len() > 100);
    let has_cjk = Path::new(r"C:\Windows\Fonts\simhei.ttf").exists()
        || Path::new(r"C:\Windows\Fonts\msyh.ttc").exists()
        || Path::new(r"C:\Windows\Fonts\simsun.ttc").exists();
    if has_cjk {
        let mut silhouettes = std::collections::HashSet::new();
        for index in 0..4u32 {
            let cell = mask_pixels(
                &cjk_bitmap,
                Some((
                    100 + index * 56,
                    0,
                    100 + (index + 1) * 56,
                    cjk_bitmap.height,
                )),
                None,
            );
            assert!(!cell.is_empty(), "cell {index}");
            let (left, top, _, _) = bbox(&cell);
            let normalized: std::collections::HashSet<(i64, i64)> = cell
                .iter()
                .map(|&(x, y)| {
                    (
                        i64::from(x) - i64::from(left),
                        i64::from(y) - i64::from(top),
                    )
                })
                .collect();
            silhouettes.insert(format!("{normalized:?}"));
        }
        assert_eq!(silhouettes.len(), 4);
    }
}

#[test]
fn legacy_real_fixtures_open_and_render() {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fixture("ppt-real/manifest.json")).expect("manifest");
    for entry in manifest.as_array().expect("array") {
        let file = entry["file"].as_str().expect("file");
        let expected = entry["expected_status"].as_u64().unwrap_or(0) as u32;
        let data = fixture(&format!("ppt-real/{file}"));
        match PptDocument::open_memory(&data) {
            Ok(doc) => {
                assert_eq!(expected, 0, "{file} should fail");
                let slides = entry["slides"].as_u64().unwrap_or(0) as usize;
                assert_eq!(doc.page_count(), slides, "{file}");
                for page in 0..slides {
                    let bitmap = render(&doc, page, 0.5);
                    assert!(bitmap.width > 0);
                }
            }
            Err(err) => assert_eq!(err.status, Status::Format, "{file}: {err}"),
        }
    }
}
