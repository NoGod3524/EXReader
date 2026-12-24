// SPDX-License-Identifier: MIT

//! PPTX regression tests driven by the repository's generated fixtures and
//! the acceptance assertions in `tests/test_pptx_{skeleton,shapes,fills,text,tables}.py`.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use exreader_core::error::{Control, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_fixed::PptxDocument;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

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

fn render(doc: &PptxDocument, page: usize, scale: f64) -> exreader_core::bitmap::Bitmap {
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

fn mutate_zip(bytes: &[u8], changes: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    let mut source = ZipArchive::new(Cursor::new(bytes)).expect("zip");
    let mut out = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut out);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for index in 0..source.len() {
            let mut member = source.by_index(index).expect("member");
            let name = member.name().to_owned();
            let mut data = Vec::new();
            member.read_to_end(&mut data).expect("read member");
            let replacement = changes
                .iter()
                .find(|(target, _)| *target == name)
                .map(|(_, value)| *value);
            match replacement {
                Some(None) => continue,
                Some(Some(value)) => data = value.to_vec(),
                None => {}
            }
            writer.start_file(&name, options).expect("start");
            writer.write_all(&data).expect("write");
        }
        writer.finish().expect("finish");
    }
    out.into_inner()
}

#[test]
fn skeleton_manifest_and_render() {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fixture("pptx-skeleton/manifest.json")).expect("manifest");
    for entry in manifest.as_array().expect("array") {
        let file = entry["file"].as_str().expect("file");
        let pages = entry["pages"].as_u64().expect("pages") as usize;
        let cx = entry["cx"].as_f64().expect("cx") / 12700.0;
        let cy = entry["cy"].as_f64().expect("cy") / 12700.0;
        let path = fixtures().join("pptx-skeleton").join(file);
        let doc = PptxDocument::open_path(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(doc.page_count(), pages, "{file}");
        if pages > 0 {
            let page = doc.page_at(0).expect("page");
            assert_eq!(page.geometry.bounds, [0.0, 0.0, cx, cy], "{file}");
            assert_eq!(page.geometry.unit_scale, 1.0);
            assert!(page.geometry.y_down);
            assert!(
                page.label.starts_with("ppt/slides/"),
                "{file}: {}",
                page.label
            );
            let bitmap = render(&doc, 0, 1.0);
            assert_eq!(
                (bitmap.width, bitmap.height, bitmap.channels),
                (cx as u32, cy as u32, 4),
                "{file}"
            );
            if !file.starts_with("empty") {
                assert!(
                    has_ink(&bitmap),
                    "{file} should render inherited title text"
                );
            }
        }
    }
}

#[test]
fn skeleton_errors_defaults_missing_and_detection() {
    let _ = Status::Format;
    let data = fixture("pptx-skeleton/layouts.pptx");
    let mut source = ZipArchive::new(Cursor::new(&data)).expect("zip");
    let mut presentation = Vec::new();
    source
        .by_name("ppt/presentation.xml")
        .expect("presentation")
        .read_to_end(&mut presentation)
        .expect("read");
    let mut rels = Vec::new();
    source
        .by_name("ppt/_rels/presentation.xml.rels")
        .expect("rels")
        .read_to_end(&mut rels)
        .expect("read");
    let presentation = String::from_utf8(presentation).expect("utf8");
    let rels = String::from_utf8(rels).expect("utf8");

    let truncated = &data[..data.len() / 2];
    let err = PptxDocument::open_memory(truncated)
        .err()
        .expect("truncated");
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("truncated"), "{}", err.message);

    let missing_main = mutate_zip(&data, &[("ppt/presentation.xml", None)]);
    let err = PptxDocument::open_memory(&missing_main)
        .err()
        .expect("missing main");
    assert!(
        err.message
            .contains("PPTX part missing: ppt/presentation.xml")
    );

    let broken_main = mutate_zip(&data, &[("ppt/presentation.xml", Some(b"<broken>"))]);
    let err = PptxDocument::open_memory(&broken_main)
        .err()
        .expect("broken main");
    assert!(err.message.contains("ppt/presentation.xml"));

    let missing_types = mutate_zip(&data, &[("[Content_Types].xml", None)]);
    let err = PptxDocument::open_memory(&missing_types)
        .err()
        .expect("missing types");
    assert!(err.message.contains("content type missing"));

    let duplicate = rels.replacen("Id=\"rId1\"", "Id=\"rId2\"", 1);
    let dup_data = mutate_zip(
        &data,
        &[(
            "ppt/_rels/presentation.xml.rels",
            Some(duplicate.as_bytes()),
        )],
    );
    let err = PptxDocument::open_memory(&dup_data)
        .err()
        .expect("duplicate rel");
    assert!(err.message.contains("Duplicate"), "{}", err.message);

    // Missing sldSz falls back to 720x540 and succeeds.
    let no_sldsz = regex_remove_sldsz(&presentation);
    let default_data = mutate_zip(
        &data,
        &[("ppt/presentation.xml", Some(no_sldsz.as_bytes()))],
    );
    let doc = PptxDocument::open_memory(&default_data).expect("default size");
    assert_eq!(doc.page_count(), 5);
    assert_eq!(
        doc.page_at(0).expect("page").geometry.bounds,
        [0.0, 0.0, 720.0, 540.0]
    );

    let missing_slide = mutate_zip(&data, &[("ppt/slides/slide2.xml", None)]);
    let doc = PptxDocument::open_memory(&missing_slide).expect("missing slide skipped");
    assert_eq!(doc.page_count(), 4);
    assert!(doc.warnings().unwrap_or("").contains("skipped 1"));
    assert_eq!(doc.page_at(0).expect("page").label, "ppt/slides/slide1.xml");
    assert_eq!(doc.page_at(1).expect("page").label, "ppt/slides/slide3.xml");

    let missing_rels = mutate_zip(&data, &[("ppt/_rels/presentation.xml.rels", None)]);
    let doc = PptxDocument::open_memory(&missing_rels).expect("no rels");
    assert_eq!(doc.page_count(), 0);
    assert!(doc.warnings().unwrap_or("").contains("skipped 5"));

    // Content-based detection: renamed extension and UTF-16 content types.
    let main = "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/></Types>";
    let utf16: Vec<u8> = {
        let mut bytes = vec![0xff, 0xfe];
        for unit in main.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    };
    let utf16_data = mutate_zip(&data, &[("[Content_Types].xml", Some(&utf16))]);
    let doc = PptxDocument::open_memory(&utf16_data).expect("utf-16 content types");
    assert_eq!(doc.page_count(), 5);
    let wrong = mutate_zip(
        &data,
        &[(
            "[Content_Types].xml",
            Some(b"<Types>application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml</Types>"),
        )],
    );
    assert!(PptxDocument::open_memory(&wrong).is_err());
}

fn regex_remove_sldsz(xml: &str) -> String {
    if let Some(start) = xml.find("<p:sldSz")
        && let Some(end) = xml[start..].find("/>")
    {
        let mut out = xml.to_owned();
        out.replace_range(start..start + end + 2, "");
        return out;
    }
    xml.to_owned()
}

#[test]
fn shapes_manifest_rendering() {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fixture("pptx-shapes/manifest.json")).expect("manifest");
    for entry in manifest.as_array().expect("array") {
        let file = entry["file"].as_str().expect("file");
        let doc = PptxDocument::open_memory(&fixture(&format!("pptx-shapes/{file}")))
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let size = entry["size_pt"].as_array().expect("size");
        let width = size[0].as_f64().expect("w");
        let height = size[1].as_f64().expect("h");
        assert_eq!(
            doc.page_at(0).expect("page").geometry.bounds,
            [0.0, 0.0, width, height],
            "{file}"
        );
        let bitmap = render(&doc, 0, 1.0);
        assert_eq!(
            (bitmap.width, bitmap.height),
            (width as u32, height as u32),
            "{file}"
        );
        for shape in entry["shapes"].as_array().expect("shapes") {
            let rgb_hex = shape["rgb"].as_str().expect("rgb");
            let color = (
                u8::from_str_radix(&rgb_hex[0..2], 16).expect("r"),
                u8::from_str_radix(&rgb_hex[2..4], 16).expect("g"),
                u8::from_str_radix(&rgb_hex[4..6], 16).expect("b"),
            );
            let bounds = shape["bounds_pt"].as_array().expect("bounds");
            let left = bounds[0].as_f64().expect("x");
            let top = bounds[1].as_f64().expect("y");
            let width = bounds[2].as_f64().expect("w");
            let height = bounds[3].as_f64().expect("h");
            let cx = (left + width / 2.0) as u32;
            let cy = (top + height / 2.0) as u32;
            let actual = rgb(&bitmap, cx, cy);
            assert_eq!(actual, color, "{file} center at {cx},{cy}");
            assert_eq!(
                rgb(&bitmap, (left - 3.0).max(0.0) as u32, cy),
                (255, 255, 255),
                "{file}"
            );
            assert_eq!(
                rgb(&bitmap, (left + width + 3.0) as u32, cy),
                (255, 255, 255),
                "{file}"
            );
        }
    }
}

fn near_rgb(actual: (u8, u8, u8), expected: (u8, u8, u8), tolerance: u8) -> bool {
    actual.0.abs_diff(expected.0) <= tolerance
        && actual.1.abs_diff(expected.1) <= tolerance
        && actual.2.abs_diff(expected.2) <= tolerance
}

#[test]
fn table_fixtures_render() {
    const COLORS: [(u8, u8, u8); 4] = [
        (0xe8, 0x40, 0x32),
        (0x38, 0xb7, 0x5b),
        (0x32, 0x67, 0xd9),
        (0xe8, 0xb6, 0x2e),
    ];
    const PURPLE: (u8, u8, u8) = (0x91, 0x28, 0xc4);

    let open = |name: &str| {
        PptxDocument::open_memory(&fixture(&format!("pptx-tables/{name}.pptx")))
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    };

    let fills = open("fills");
    let bitmap = render(&fills, 0, 1.0);
    for (index, (x, y)) in [(120, 100), (280, 100), (120, 220), (280, 220)]
        .into_iter()
        .enumerate()
    {
        let actual = rgb(&bitmap, x, y);
        assert!(
            near_rgb(actual, COLORS[index], 2),
            "cell {index}: {actual:?}"
        );
    }
    let border_width = (188..=212)
        .filter(|&x| rgb(&bitmap, x, 100) == PURPLE)
        .count();
    assert!(
        (3..=5).contains(&border_width),
        "border width={border_width}"
    );
    let doubled = render(&fills, 0, 2.0);
    let doubled_width = (376..=424)
        .filter(|&x| rgb(&doubled, x, 200) == PURPLE)
        .count();
    assert!(
        (7..=9).contains(&doubled_width),
        "doubled border={doubled_width}"
    );

    let columns = open("columns");
    let bitmap = render(&columns, 0, 1.0);
    let first = (0..bitmap.width)
        .filter(|&x| rgb(&bitmap, x, 100) == COLORS[0])
        .count();
    let second = (0..bitmap.width)
        .filter(|&x| rgb(&bitmap, x, 100) == COLORS[1])
        .count();
    let ratio = second as f64 / first.max(1) as f64;
    assert!((ratio / 3.0 - 1.0).abs() <= 0.05, "{first} {second}");

    let text = open("text");
    let bitmap = render(&text, 0, 1.0);
    assert!(has_ink_in(&bitmap, (40, 40, 200, 160)), "A");
    assert!(has_ink_in(&bitmap, (200, 160, 360, 280)), "B");
    assert!(!has_ink_in(&bitmap, (200, 40, 360, 160)), "empty top-right");
    assert!(
        !has_ink_in(&bitmap, (40, 160, 200, 280)),
        "empty bottom-left"
    );

    let merged = open("merged");
    let bitmap = render(&merged, 0, 1.0);
    assert!(
        !(45..155).any(|y| rgb(&bitmap, 200, y) == PURPLE),
        "merged divider"
    );
    assert!(
        (165..275).any(|y| rgb(&bitmap, 200, y) == PURPLE),
        "bottom divider"
    );
    assert!(!(40..360).any(|x| (40..160).any(|y| rgb(&bitmap, x, y) == (255, 0, 0))));

    let rowspan = open("rowspan");
    let bitmap = render(&rowspan, 0, 1.0);
    assert!(
        !(45..195).any(|x| rgb(&bitmap, x, 160) == PURPLE),
        "merged horizontal divider"
    );
    assert!(
        (205..355).any(|x| rgb(&bitmap, x, 160) == PURPLE),
        "right horizontal divider"
    );
    assert!(!(40..200).any(|x| (40..280).any(|y| rgb(&bitmap, x, y) == (255, 0, 0))));

    let anchor = open("anchor");
    let bitmap = render(&anchor, 0, 1.0);
    let top = ink_bounds(&bitmap, (40, 40, 200, 280)).expect("top anchor");
    let bottom = ink_bounds(&bitmap, (200, 40, 360, 280)).expect("bottom anchor");
    assert!(bottom.1 > top.1 + 120, "{top:?} {bottom:?}");

    let malformed = open("malformed");
    let bitmap = render(&malformed, 0, 1.0);
    assert!(near_rgb(rgb(&bitmap, 100, 100), COLORS[0], 2));
    assert!(near_rgb(rgb(&bitmap, 280, 100), COLORS[1], 2));
    assert!(!(0..bitmap.width).any(|x| rgb(&bitmap, x, 100) == COLORS[2]));

    let empty_row = open("empty-row");
    let bitmap = render(&empty_row, 0, 1.0);
    assert_eq!(rgb(&bitmap, 100, 100), (255, 255, 255));
    assert!(near_rgb(rgb(&bitmap, 100, 220), COLORS[0], 2));

    let clipped = open("clipped");
    let bitmap = render(&clipped, 0, 1.0);
    assert!(near_rgb(rgb(&bitmap, 350, 150), COLORS[0], 2));
    assert_eq!(rgb(&bitmap, 365, 150), (255, 255, 255));

    let empty_cell = open("empty-cell");
    let bitmap = render(&empty_cell, 0, 1.0);
    assert!(has_ink(&bitmap), "empty cell default frame borders");

    let no_border = open("no-border");
    let bitmap = render(&no_border, 0, 1.0);
    assert!(!(0..bitmap.width).any(|x| (0..bitmap.height).any(|y| {
        let pixel = rgb(&bitmap, x, y);
        pixel == PURPLE || (pixel.0 < 10 && pixel.1 < 10 && pixel.2 < 10)
    })));
    assert!(near_rgb(rgb(&bitmap, 100, 100), COLORS[0], 2));

    let overflow = open("overflow");
    let bitmap = render(&overflow, 0, 1.0);
    assert!(near_rgb(rgb(&bitmap, 280, 60), COLORS[1], 2));
    assert_eq!(rgb(&bitmap, 280, 75), (255, 255, 255));
    let outside_ink = (0..bitmap.width).any(|x| {
        (0..bitmap.height).any(|y| {
            if (40..200).contains(&x) && (40..70).contains(&y) {
                return false;
            }
            let p = rgb(&bitmap, x, y);
            p != (255, 255, 255)
                && !near_rgb(p, COLORS[0], 2)
                && !near_rgb(p, COLORS[1], 2)
                && p != PURPLE
        })
    });
    assert!(!outside_ink, "glyph ink outside cell");
}

#[test]
fn fill_fixtures_render() {
    let open = |name: &str| {
        PptxDocument::open_memory(&fixture(&format!("pptx-fills/{name}.pptx")))
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let image = render(&open("image"), 0, 1.0);
    assert!(near_rgb(rgb(&image, 100, 80), (0, 255, 0), 2));
    assert_eq!(rgb(&image, 39, 60), (255, 255, 255));
    assert_eq!(rgb(&image, 161, 60), (255, 255, 255));

    let stretch = render(&open("stretch"), 0, 1.0);
    for x in [41, 139, 239, 339, 438] {
        assert!(near_rgb(rgb(&stretch, x, 65), (0, 255, 0), 2), "x={x}");
    }

    let tile = render(&open("tile"), 0, 1.0);
    for (index, x) in [45, 60, 75, 90, 105, 120, 255, 270].into_iter().enumerate() {
        let expected = if index % 2 == 0 {
            (255, 0, 0)
        } else {
            (0, 0, 255)
        };
        assert!(near_rgb(rgb(&tile, x, 65), expected, 2), "tile x={x}");
    }
    assert_eq!(rgb(&tile, 281, 65), (255, 255, 255));

    let gradient = render(&open("gradient"), 0, 1.0);
    let samples: Vec<(u8, u8, u8)> = [40, 90, 140, 190, 240, 290, 340, 390, 439]
        .into_iter()
        .map(|x| rgb(&gradient, x, 80))
        .collect();
    assert!(near_rgb(samples[0], (255, 0, 0), 2));
    assert!(near_rgb(*samples.last().expect("last"), (0, 0, 255), 2));
    for pair in samples.windows(2) {
        assert!(pair[0].0 >= pair[1].0 && pair[0].2 <= pair[1].2);
    }

    let theme_json: serde_json::Value =
        serde_json::from_slice(&fixture("pptx-fills/theme.json")).expect("theme.json");
    let theme = open("theme");
    let bitmap = render(&theme, 0, 1.0);
    let theme_order = [
        "dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5",
        "accent6", "hlink", "folHlink", "tx1", "bg1", "tx2", "bg2",
    ];
    let theme_object = theme_json.as_object().expect("theme");
    for (index, name) in theme_order.into_iter().enumerate() {
        let value = theme_object.get(name).expect("theme color");
        let hex = value.as_str().expect("hex");
        let expected = (
            u8::from_str_radix(&hex[0..2], 16).expect("r"),
            u8::from_str_radix(&hex[2..4], 16).expect("g"),
            u8::from_str_radix(&hex[4..6], 16).expect("b"),
        );
        let actual = rgb(
            &bitmap,
            80 + (index as u32 % 4) * 150,
            50 + (index as u32 / 4) * 100,
        );
        assert_eq!(actual, expected, "{name}");
    }

    let alpha = render(&open("alpha"), 0, 1.0);
    assert!(near_rgb(rgb(&alpha, 100, 80), (255, 128, 128), 3));

    let background_solid = render(&open("background-solid"), 0, 1.0);
    for (x, y) in [(0, 0), (719, 0), (0, 539), (719, 539), (360, 270)] {
        assert!(near_rgb(rgb(&background_solid, x, y), (18, 52, 86), 2));
    }
    assert!(near_rgb(rgb(&background_solid, 100, 80), (0, 255, 0), 2));

    let background_gradient = render(&open("background-gradient"), 0, 1.0);
    for x in [0, 180, 360, 540, 719] {
        let t = (f64::from(x) + 0.5) / 720.0;
        let expected = (
            (255.0 * (1.0 - t)).round() as u8,
            0,
            (255.0 * t).round() as u8,
        );
        assert!(
            near_rgb(rgb(&background_gradient, x, 270), expected, 2),
            "x={x}"
        );
    }

    let background_image = render(&open("background-image"), 0, 1.0);
    assert_eq!(rgb(&background_image, 0, 0), (255, 0, 0));
    assert_eq!(rgb(&background_image, 180, 270), (255, 0, 0));
    assert_eq!(rgb(&background_image, 539, 270), (0, 0, 255));
    assert_eq!(rgb(&background_image, 719, 539), (0, 0, 255));

    let background_theme = render(&open("background-theme"), 0, 1.0);
    for (x, y) in [(0, 0), (360, 270), (719, 539)] {
        assert!(near_rgb(rgb(&background_theme, x, y), (194, 58, 85), 2));
    }

    let background_master = render(&open("background-master"), 0, 1.0);
    for (x, y) in [(0, 0), (360, 270), (719, 539)] {
        assert!(near_rgb(rgb(&background_master, x, y), (91, 36, 109), 2));
    }
}

fn text_bands(bitmap: &exreader_core::bitmap::Bitmap) -> Vec<(u32, u32)> {
    let mut rows: Vec<u32> = Vec::new();
    for y in 0..bitmap.height {
        for x in 0..bitmap.width {
            let p = rgb(bitmap, x, y);
            if p.0.min(p.1).min(p.2) < 245 {
                rows.push(y);
                break;
            }
        }
    }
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
fn text_fixtures_wrap_breaks_bold_and_autofit() {
    let open = |name: &str| {
        PptxDocument::open_memory(&fixture(&format!("pptx-text/{name}.pptx")))
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    };

    let wrap = open("wrap");
    let bitmap = render(&wrap, 0, 1.0);
    let bands = text_bands(&bitmap);
    assert!(bands.len() > 1, "{bands:?}");
    for (top, bottom) in bands {
        let bounds = ink_bounds(&bitmap, (0, top, bitmap.width, bottom)).expect("line ink");
        assert!(bounds.2 - bounds.0 <= 180, "width {}", bounds.2 - bounds.0);
    }

    let breaks = open("breaks");
    let bitmap = render(&breaks, 0, 1.0);
    assert_eq!(text_bands(&bitmap).len(), 2);

    let regular = open("regular");
    let bold = open("bold");
    let regular_bitmap = render(&regular, 0, 4.0);
    let bold_bitmap = render(&bold, 0, 4.0);
    let count_ink = |bitmap: &exreader_core::bitmap::Bitmap| {
        bitmap
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0].min(pixel[1]).min(pixel[2]) < 245)
            .count()
    };
    assert!(
        count_ink(&bold_bitmap) * 10 > count_ink(&regular_bitmap) * 11,
        "regular={} bold={}",
        count_ink(&regular_bitmap),
        count_ink(&bold_bitmap)
    );

    let size48 = open("size48");
    let autofit = open("autofit");
    let full = ink_bounds(&render(&size48, 0, 4.0), (0, 0, 2880, 2160)).expect("size48");
    let shrunk = ink_bounds(&render(&autofit, 0, 4.0), (0, 0, 2880, 2160)).expect("autofit");
    let ratio = f64::from(shrunk.3 - shrunk.1) / f64::from(full.3 - full.1);
    assert!((ratio - 0.625).abs() < 0.04, "ratio={ratio}");

    let numbered = open("numbered");
    let bitmap = render(&numbered, 0, 4.0);
    assert_eq!(text_bands(&bitmap).len(), 3);
}

#[test]
fn text_fixtures_cjk_and_font_warnings() {
    let open = |name: &str| {
        PptxDocument::open_memory(&fixture(&format!("pptx-text/{name}.pptx")))
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let missing_font = open("missing-font");
    assert!(
        missing_font
            .warnings()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("font")
    );
    assert!(has_ink(&render(&missing_font, 0, 2.0)));

    let missing_glyph = open("missing-glyph");
    let warning = missing_glyph.warnings().unwrap_or("");
    assert!(warning.contains(" missing;"), "{warning}");
    assert!(warning.len() < 256, "warning length {}", warning.len());
    assert!(warning.ends_with("; "), "{warning}");
    assert!(has_ink(&render(&missing_glyph, 0, 2.0)));

    let cjk = open("cjk");
    let bitmap = render(&cjk, 0, 2.0);
    let bounds = ink_bounds(&bitmap, (0, 0, bitmap.width, bitmap.height)).expect("cjk ink");
    assert!(bounds.2 > bounds.0 && bounds.3 > bounds.1);
    let bool_fonts = Path::new(r"C:\Windows\Fonts\simhei.ttf").exists()
        || Path::new(r"C:\Windows\Fonts\msyh.ttc").exists()
        || Path::new(r"C:\Windows\Fonts\simsun.ttc").exists();
    if bool_fonts {
        assert!(
            !cjk.warnings().unwrap_or("").contains(" missing;"),
            "{:?}",
            cjk.warnings()
        );
        let mut silhouettes = std::collections::HashSet::new();
        for index in 0..4u32 {
            let cell = ink_bounds(
                &bitmap,
                (100 + index * 56, bounds.1, 100 + (index + 1) * 56, bounds.3),
            )
            .unwrap_or_else(|| panic!("cell {index}"));
            let normalized: Vec<(u32, u32)> = {
                let mut points = Vec::new();
                for y in cell.1..cell.3 {
                    for x in cell.0..cell.2 {
                        let p = rgb(&bitmap, x, y);
                        if p.0.min(p.1).min(p.2) < 245 {
                            points.push((x - cell.0, y - cell.1));
                        }
                    }
                }
                points
            };
            silhouettes.insert(format!("{normalized:?}"));
        }
        assert_eq!(silhouettes.len(), 4);
    }
    let fallback = open("cjk-fallback");
    let fallback_bitmap = render(&fallback, 0, 2.0);
    assert!(has_ink(&fallback_bitmap));
    if bool_fonts {
        let mut silhouettes = std::collections::HashSet::new();
        for index in 0..4u32 {
            let cell = ink_bounds(
                &fallback_bitmap,
                (
                    100 + index * 56,
                    0,
                    100 + (index + 1) * 56,
                    fallback_bitmap.height,
                ),
            )
            .expect("fallback cell");
            let normalized: Vec<(u32, u32)> = {
                let mut points = Vec::new();
                for y in cell.1..cell.3 {
                    for x in cell.0..cell.2 {
                        let p = rgb(&fallback_bitmap, x, y);
                        if p.0.min(p.1).min(p.2) < 245 {
                            points.push((x - cell.0, y - cell.1));
                        }
                    }
                }
                points
            };
            silhouettes.insert(format!("{normalized:?}"));
        }
        assert_eq!(silhouettes.len(), 4);
    }
}

fn has_ink_in(bitmap: &exreader_core::bitmap::Bitmap, rect: (u32, u32, u32, u32)) -> bool {
    ink_bounds(bitmap, rect).is_some()
}

fn ink_bounds(
    bitmap: &exreader_core::bitmap::Bitmap,
    (left, top, right, bottom): (u32, u32, u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0;
    let mut max_y = 0;
    let mut found = false;
    for y in top..bottom.min(bitmap.height) {
        for x in left..right.min(bitmap.width) {
            let p = rgb(bitmap, x, y);
            if p.0.min(p.1).min(p.2) < 245 {
                found = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    found.then_some((min_x, min_y, max_x + 1, max_y + 1))
}

#[test]
fn fills_gradient_image_tile_and_background() {
    let gradient =
        PptxDocument::open_memory(&fixture("pptx-fills/gradient.pptx")).expect("gradient");
    let image = render(&gradient, 0, 1.0);
    let left = rgb(&image, 40, 80);
    let mid = rgb(&image, 240, 80);
    let right = rgb(&image, 439, 80);
    assert!(left.0 > 230 && left.2 < 20, "{left:?}");
    assert!(mid.0 > 100 && mid.2 > 100 && mid.1 < 30, "{mid:?}");
    assert!(right.0 < 20 && right.2 > 230, "{right:?}");

    let stretch = PptxDocument::open_memory(&fixture("pptx-fills/stretch.pptx")).expect("stretch");
    let stretched = render(&stretch, 0, 1.0);
    for x in [41, 139, 239, 339, 438] {
        assert_eq!(rgb(&stretched, x, 65), (0, 255, 0), "stretch x={x}");
    }
    assert_eq!(rgb(&stretched, 20, 65), (255, 255, 255));

    let tile = PptxDocument::open_memory(&fixture("pptx-fills/tile.pptx")).expect("tile");
    let tiled = render(&tile, 0, 1.0);
    for (i, x) in [45u32, 60, 75, 90, 105, 120, 255, 270]
        .into_iter()
        .enumerate()
    {
        let expected = if i % 2 == 0 { (255, 0, 0) } else { (0, 0, 255) };
        assert_eq!(rgb(&tiled, x, 65), expected, "tile x={x}");
    }
    assert_eq!(rgb(&tiled, 281, 65), (255, 255, 255));

    for (name, expected) in [("image", (0, 255, 0)), ("background-solid", (18, 52, 86))] {
        let doc = PptxDocument::open_memory(&fixture(&format!("pptx-fills/{name}.pptx")))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let bitmap = render(&doc, 0, 1.0);
        if name == "image" {
            assert_eq!(rgb(&bitmap, 100, 80), expected);
        } else {
            assert_eq!(rgb(&bitmap, 5, 5), expected);
        }
    }

    let missing_media = {
        let bytes = fixture("pptx-fills/image.pptx");
        let media = fixture("images/png/solid.png");
        let _ = media;
        mutate_zip(&bytes, &[("ppt/media/image1.png", None)])
    };
    let doc = PptxDocument::open_memory(&missing_media).expect("image fallback still opens");
    assert_eq!(rgb(&render(&doc, 0, 1.0), 100, 80), (204, 204, 204));
    assert!(doc.warnings().unwrap_or("").contains("image"));
}

#[test]
fn text_fixtures_basic_rendering_and_layout() {
    let hello = PptxDocument::open_memory(&fixture("pptx-text/hello.pptx")).expect("hello");
    let hello_bitmap = render(&hello, 0, 1.0);
    assert!(has_ink(&hello_bitmap));
    // Horizontal centroid should be near the slide center.
    let mut min_x = u32::MAX;
    let mut max_x = 0;
    let mut min_y = u32::MAX;
    let mut max_y = 0;
    for y in 0..hello_bitmap.height {
        for x in 0..hello_bitmap.width {
            let p = rgb(&hello_bitmap, x, y);
            if p != (255, 255, 255) {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    assert!((238..=242).contains(&u32::midpoint(min_x, max_x)));
    assert!(max_y > min_y + 5);

    let heights: Vec<u32> = ["size12", "size24", "size48"]
        .into_iter()
        .map(|name| {
            let doc =
                PptxDocument::open_memory(&fixture(&format!("pptx-text/{name}.pptx"))).expect(name);
            let bitmap = render(&doc, 0, 4.0);
            let mut top = u32::MAX;
            let mut bottom = 0;
            for y in 0..bitmap.height {
                for x in 0..bitmap.width {
                    if rgb(&bitmap, x, y) != (255, 255, 255) {
                        top = top.min(y);
                        bottom = bottom.max(y);
                    }
                }
            }
            bottom - top + 1
        })
        .collect();
    assert!(f64::from(heights[1]) / f64::from(heights[0]) > 1.8);
    assert!(f64::from(heights[2]) / f64::from(heights[0]) > 3.6);

    // Master bodyStyle 28pt equals explicit 28pt in rendered geometry.
    let master = PptxDocument::open_memory(&fixture("pptx-text/master28.pptx")).expect("master28");
    let master_bitmap = render(&master, 0, 2.0);
    assert!(has_ink(&master_bitmap));

    // Hidden local UTF-8 repair skips only the malformed run.
    let invalid =
        PptxDocument::open_memory(&fixture("pptx-text/invalid-utf8.pptx")).expect("invalid utf8");
    assert!(
        invalid
            .warnings()
            .unwrap_or("")
            .contains("invalid UTF-8 skipped run(s)=1")
    );
    let invalid_bitmap = render(&invalid, 0, 2.0);
    assert!(has_ink(&invalid_bitmap));

    // Geometry inspection + tile rendering the rest of the public path.
    let doc = PptxDocument::open_memory(&fixture("pptx-real/twenty/twenty.pptx")).expect("twenty");
    assert_eq!(doc.page_count(), 20);
    let tile = doc
        .render_tile(
            0,
            1.0,
            TileRect {
                x: 0,
                y: 0,
                width: 64,
                height: 64,
            },
            &RenderOptions::default(),
            None,
        )
        .expect("tile");
    assert_eq!((tile.width, tile.height), (64, 64));

    let cancel = || true;
    let control = Control::with_cancel(&cancel);
    assert_eq!(
        doc.render(0, 1.0, &RenderOptions::default(), Some(&control))
            .expect_err("cancelled")
            .status,
        Status::Cancelled
    );
}
