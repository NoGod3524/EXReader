// SPDX-License-Identifier: MIT
//! Positioned glyphs and pixel probes shared with the public C fixture suites.
use exreader_core::{
    bitmap::Bitmap,
    error::{Result, Status},
};
use exreader_reflow::*;
use std::path::PathBuf;
use std::sync::Arc;

fn bytes(file: &str) -> Vec<u8> {
    std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/fonts")
            .join(file),
    )
    .unwrap()
}
fn font(file: &str) -> Arc<FontSet> {
    Arc::new(FontSet::create(&[FontInput::from_vec(bytes(file), 0)]).unwrap())
}
fn glyph(id: u32) -> Glyph {
    Glyph {
        start: 0,
        end: 1,
        codepoint: 65,
        glyph: id,
        x: 220.,
        baseline: 200.,
        advance: 100.,
        size: 100.,
        page: 0,
        node: usize::MAX,
        color: 0xff,
        flags: 0,
        clip_left: 0.,
        clip_right: 440.,
        line_height: 100.,
        cluster_start: 0,
        cluster_end: 1,
        boundaries: 0,
        font_index: 0,
        offset_x: 0.,
        offset_y: 0.,
        bidi_level: 0,
    }
}
fn page(font: &Arc<FontSet>, g: Glyph) -> Layout {
    page_with_glyphs(font, vec![g])
}
fn page_with_glyphs(font: &Arc<FontSet>, glyphs: Vec<Glyph>) -> Layout {
    let count = glyphs.len();
    let input = PositionedInput {
        pages: vec![PositionedPage {
            width: 440.,
            height: 400.,
            content: Page {
                start: 0,
                end: 1,
                line_start: 0,
                line_count: 1,
                box_start: 0,
                box_count: 0,
            },
            paint_start: 0,
            paint_count: count,
        }],
        lines: vec![Line {
            start: 0,
            end: 1,
            glyph_start: 0,
            glyph_count: count,
            x: 0.,
            y: 0.,
            page: 0,
            width: 100.,
            height: 100.,
        }],
        glyphs,
        boxes: vec![],
        paints: (0..count)
            .map(|index| PaintCmd {
                kind: PaintKind::Glyph,
                flags: 0,
                index,
            })
            .collect(),
    };
    Layout::create_positioned(
        Some(Arc::clone(font)),
        input,
        &LayoutConfig {
            page: LayoutOptions {
                width: 440.,
                height: 400.,
                margin: 0.,
                ..LayoutOptions::default()
            },
            ..LayoutConfig::default()
        },
    )
    .unwrap()
}
fn render(font: &Arc<FontSet>, g: Glyph) -> Result<Bitmap> {
    render_page_color(&page(font, g), None, 0)
}
fn sample(font: &Arc<FontSet>, id: u32, x: u32, y: u32, want: [u8; 3], tol: u8) {
    let b = render(font, glyph(id)).unwrap_or_else(|e| panic!("gid {id} {e}"));
    let px = b.pixel_rgba(x, y).unwrap();
    assert!(
        px.into_iter().zip(want).all(|(a, b)| a.abs_diff(b) <= tol),
        "gid {id} at ({x},{y}) got {px:?} expected {want:?}"
    );
}
#[test]
fn svg_glyphs_and_rejections() {
    let f = font("svgfont.ttf");
    for (id, x, y, c) in [
        (2, 250, 150, [224, 32, 32]),
        (3, 290, 150, [0, 0, 255]),
        (5, 270, 150, [0, 128, 255]),
        (6, 270, 150, [255, 128, 0]),
        (7, 270, 170, [128, 0, 255]),
        (9, 270, 150, [32, 64, 255]),
        (10, 270, 150, [255; 3]),
        (11, 250, 150, [255, 127, 127]),
        (12, 250, 150, [255, 127, 127]),
        (14, 250, 140, [0, 160, 160]),
        (15, 270, 150, [160, 0, 160]),
        (16, 260, 140, [0, 128, 64]),
        (17, 270, 120, [64, 96, 192]),
        (18, 250, 150, [0, 128, 0]),
        (19, 250, 150, [10, 20, 30]),
        (20, 250, 130, [255, 160, 0]),
        (21, 260, 150, [0, 255, 0]),
        (22, 250, 150, [128, 64, 0]),
        (23, 250, 150, [32, 192, 32]),
        (39, 250, 150, [192, 32, 32]),
        (40, 270, 150, [32, 32, 192]),
    ] {
        assert_eq!(f.color_info(0, id).unwrap().kind, FontColorKind::Svg);
        sample(&f, id, x, y, c, 1);
    }
    for id in (24..=38).chain(41..=46) {
        let want = match id {
            35 | 36 | 41 | 42 | 46 => Status::Limit,
            32 | 44 => Status::Format,
            _ => Status::Unsupported,
        };
        assert_eq!(
            render(&f, glyph(id))
                .err()
                .unwrap_or_else(|| panic!("unexpectedly accepted glyph {id}"))
                .status,
            want,
            "gid {id}"
        );
    }
    let mut g = glyph(13);
    g.color = 0x0000_ffff;
    assert_eq!(
        render(&f, g).unwrap().pixel_rgba(250, 150),
        Some([0, 0, 255, 255])
    );
    g.flags = GLYPH_VERTICAL | GLYPH_SIDEWAYS;
    assert_eq!(
        render(&f, g).unwrap().pixel_rgba(250, 240),
        Some([0, 0, 255, 255])
    );
}

// Replace just the SVG table of the SDK fixture, retaining its glyph IDs.
fn svg_table(document: &[u8]) -> Vec<u8> {
    let mut table = vec![0; 24];
    table[5] = 10;
    table[11] = 1;
    table[13] = 2;
    table[15] = 2;
    table[19] = 14;
    table[20..24].copy_from_slice(&(document.len() as u32).to_be_bytes());
    table.extend_from_slice(document);
    table
}

fn with_svg_table(table: &[u8]) -> Arc<FontSet> {
    let mut data = bytes("svgfont.ttf");
    let record = (0..be(&data, 4, 2))
        .map(|i| 12 + 16 * i)
        .find(|&at| &data[at..at + 4] == b"SVG ")
        .unwrap();
    let start = data.len().next_multiple_of(4);
    data.resize(start, 0);
    data[record + 8..record + 12].copy_from_slice(&(start as u32).to_be_bytes());
    data[record + 12..record + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
    data.extend_from_slice(table);
    Arc::new(FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap())
}

#[test]
fn svg_directory_errors_are_lazy_and_validate_all_records() {
    for (at, value, status) in [
        (6, 1, Status::Font),    // reserved field
        (11, 0, Status::Font),   // zero records
        (10, 16, Status::Limit), // 4097 records
        (14, 255, Status::Font), // end exceeds maxp
        (16, 255, Status::Font), // document outside the table
        (11, 2, Status::Font),   // truncated second record
    ] {
        let mut table = svg_table(b"<svg/>");
        table[at] = value;
        let f = with_svg_table(&table);
        for _ in 0..2 {
            assert_eq!(f.color_info(0, 2).unwrap_err().status, status);
        }
    }
    let mut table = svg_table(b"");
    let empty = with_svg_table(&table);
    assert_eq!(empty.color_info(0, 2).unwrap().kind, FontColorKind::Svg);
    assert_eq!(render(&empty, glyph(2)).unwrap_err().status, Status::Font);

    // An invalid later record must fail even for a covered first glyph.
    table[11] = 2;
    table.extend_from_within(12..24);
    table[19] = 26;
    table[31] = 26;
    assert_eq!(
        with_svg_table(&table).color_info(0, 2).unwrap_err().status,
        Status::Font
    );

    let mut table = svg_table(b"");
    let max = 4 * 1024 * 1024;
    table.resize(24 + max + 1, 0);
    table[20..24].copy_from_slice(&((max + 1) as u32).to_be_bytes());
    assert_eq!(
        with_svg_table(&table).color_info(0, 2).unwrap_err().status,
        Status::Font
    );
    table[20..24].copy_from_slice(&(max as u32).to_be_bytes());
    table.resize(2 * max, 0);
    assert_eq!(
        with_svg_table(&table).color_info(0, 2).unwrap().kind,
        FontColorKind::Svg
    );
    table.push(0);
    assert_eq!(
        with_svg_table(&table).color_info(0, 2).unwrap_err().status,
        Status::Limit
    );
}

#[test]
fn svg_cancelled_directory_can_retry_and_warm_queries_still_cancel() {
    use exreader_core::error::Control;
    let f = font("svgfont.ttf");
    let polls = std::cell::Cell::new(0);
    let stop = || {
        polls.set(polls.get() + 1);
        polls.get() == 2
    };
    let control = Control::with_cancel(&stop);
    assert_eq!(
        f.color_info_with_control(0, 2, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert_eq!(f.color_info(0, 1).unwrap().kind, FontColorKind::None);
    for id in [2, 39, 40, 46] {
        polls.set(0);
        assert_eq!(
            f.color_info_with_control(0, id, Some(&control))
                .unwrap()
                .kind,
            FontColorKind::Svg
        );
        assert_eq!(polls.get(), 1);
    }
    assert_eq!(
        f.color_info_with_control(0, 2, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
}

#[test]
fn svg_gzip_document_limits_and_errors_are_checked_at_paint() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(b"<svg viewBox='0 0 1000 1000'><!--")
        .unwrap();
    encoder.write_all(&vec![b'x'; 1024 * 1024]).unwrap();
    encoder
        .write_all(b"--><rect width='800' height='800' fill='red'/></svg>")
        .unwrap();
    let mut data = encoder.finish().unwrap();
    let paint = |data: &[u8]| {
        let f = with_svg_table(&svg_table(data));
        assert_eq!(f.color_info(0, 2).unwrap().kind, FontColorKind::Svg);
        render(&f, glyph(2))
    };
    assert_eq!(
        paint(&data).unwrap().pixel_rgba(250, 150),
        Some([255, 0, 0, 255])
    );
    assert_eq!(paint(&data[..10]).unwrap_err().status, Status::Font);
    let end = data.len();
    data[end - 4..].copy_from_slice(&4_194_305_u32.to_le_bytes());
    assert_eq!(paint(&data).unwrap_err().status, Status::Limit);
}

#[test]
fn svg_rect_zero_radii_and_explicit_aspect_ratio() {
    let document = |aspect: &str, radius: &str| {
        let xml = format!(
            "<svg viewBox='0 0 1000 1000' {aspect}><rect width='800' height='800' fill='red' {radius}/></svg>"
        );
        render(&with_svg_table(&svg_table(xml.as_bytes())), glyph(2))
    };
    let plain = document("", "").unwrap();
    assert_eq!(plain.pixel_rgba(250, 150), Some([255, 0, 0, 255]));
    let rect = document("preserveAspectRatio='none'", "rx='0' ry='0'").unwrap();
    assert_eq!(rect.pixels, plain.pixels);
    for result in [
        document("", "rx='10'"),
        document("preserveAspectRatio='xMidYMid meet'", ""),
        document("width='0'", ""),
    ] {
        assert_eq!(result.unwrap_err().status, Status::Unsupported);
    }
}

// Native positioned-page probes on antialiased edges. The tiny glyphs
// expose both path conversion and intermediate resampling errors.
#[test]
fn fractional_color_glyph_edges_keep_the_native_sample_grid() {
    let svg = font("svgfont.ttf");
    for (id, size, x, y, expected) in [
        (5, 14., 224, 187, [239, 247, 255, 255]),
        (6, 14., 224, 189, [255, 232, 209, 255]),
        (6, 17.5, 224, 187, [255, 211, 166, 255]),
        (8, 24., 226, 182, [92, 92, 92, 255]),
        (9, 24., 221, 186, [231, 234, 255, 255]),
        (17, 14., 224, 187, [244, 246, 251, 255]),
    ] {
        let g = Glyph {
            size,
            advance: size,
            line_height: size,
            ..glyph(id)
        };
        assert_eq!(
            render(&svg, g).unwrap().pixel_rgba(x, y),
            Some(expected),
            "SVG {id} at {size}"
        );
    }

    let colr = font("colrv1.ttf");
    for (id, x, expected) in [(24, 219, 127), (25, 231, 229)] {
        let g = Glyph {
            size: 14.,
            advance: 14.,
            line_height: 14.,
            ..glyph(id)
        };
        assert_eq!(
            render(&colr, g).unwrap().pixel_rgba(x, 194),
            Some([255, expected, expected, 255])
        );
    }
    let g = Glyph {
        x: 220.45,
        baseline: 200.55,
        size: 23.25,
        advance: 23.25,
        line_height: 23.25,
        flags: GLYPH_VERTICAL | GLYPH_SIDEWAYS,
        color: 0x00aa_ff9f,
        ..glyph(26)
    };
    let rotated = render(&colr, g).unwrap();
    assert_eq!(rotated.pixel_rgba(220, 210), Some([255, 144, 144, 255]));
    assert_eq!(rotated.pixel_rgba(238, 219), Some([255, 207, 207, 255]));
}

#[test]
fn sbix_cbdt_strikes_bearings_and_rotation() {
    for file in ["bitmap.ttf", "cbdt.ttf"] {
        let f = font(file);
        for (size, width, scale) in [(5., 8, 0.5), (10., 8, 1.), (15., 16, 0.75), (100., 16, 5.)] {
            let im = f.glyph_image(0, 2, size).unwrap().unwrap();
            assert_eq!(im.bitmap.width, width);
            assert!(
                (im.scale - scale).abs() < 1e-5
                    && (im.left - size / 10.).abs() < 1e-5
                    && (im.top + size * 0.6).abs() < 1e-5
            );
        }
        let mut g = glyph(2);
        g.x = 10.;
        g.baseline = 100.;
        let im = render(&f, g).unwrap();
        assert_eq!(im.pixel_rgba(35, 60), Some([0, 255, 0, 255]));
        assert_eq!(im.pixel_rgba(85, 60), Some([127, 127, 255, 255]));
        g.flags = GLYPH_VERTICAL | GLYPH_SIDEWAYS;
        let im = render(&f, g).unwrap();
        assert_eq!(im.pixel_rgba(30, 125), Some([0, 255, 0, 255]));
        for size in [0., 4097., f32::NAN] {
            assert_eq!(
                f.glyph_image(0, 2, size).unwrap_err().status,
                Status::Argument
            );
        }
        assert_eq!(
            f.glyph_image(0, 999, 100.).unwrap_err().status,
            Status::Argument
        );
    }
    let f = font("bitmap.ttf");
    let im = f.glyph_image(0, 5, 100.).unwrap().unwrap();
    assert!((im.left - 40.).abs() < 0.01 && (im.top + 90.).abs() < 0.01);
    for id in [7, 10] {
        assert_eq!(
            f.glyph_image(0, id, 100.).unwrap().unwrap().bitmap.width,
            16
        );
    }
    assert_eq!(f.glyph_image(0, 9, 100.).unwrap_err().status, Status::Font);
    assert_eq!(f.glyph_image(0, 3, 100.).unwrap().unwrap().bitmap.width, 8);
    let f = font("cbdt.ttf");
    // At 9 px the 10-ppem strike's six-pixel bearing rounds to -5.4
    // only when the scale is retained until after multiplication.
    let image = f.glyph_image(0, 2, 9.).unwrap().unwrap();
    assert_eq!(image.top.to_bits(), (-5.4f32).to_bits());
    for id in 0..=10 {
        assert_eq!(
            f.glyph_image(0, id, 100.).unwrap().is_none(),
            matches!(id, 1 | 8 | 9)
        );
    }
}
#[test]
fn grayscale_cache_uses_character_size_and_skips_subunit_glyphs() {
    let f = Arc::new(
        FontSet::open(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let id = f.map_fallback(u32::from('A')).unwrap().1;
    let at = |size| Glyph { size, ..glyph(id) };
    let tiny = render(&f, at(1. / 128.)).unwrap();
    assert!(tiny.pixels.iter().all(|&v| v == 255));
    assert_eq!(f.cache_stats().glyph_requests, 0);
    let glyphs = (0..512u16)
        .map(|i| at(17. + f32::from(i) * 0.00001))
        .collect();
    let layout = page_with_glyphs(&f, glyphs);
    render_page_color(&layout, None, 0).unwrap();
    let stats = f.cache_stats();
    assert_eq!(
        (stats.glyph_requests, stats.glyph_hits, stats.glyph_misses),
        (512, 511, 1)
    );
    render(&f, at(17. + 1. / 128.)).unwrap();
    render(&f, at(1. / 64.)).unwrap();
    assert_eq!(f.cache_stats().glyph_misses, 3);

    let color = font("svgfont.ttf");
    for size in [17., 17.001] {
        render(&color, Glyph { size, ..glyph(2) }).unwrap();
    }
    assert_eq!(color.cache_stats().glyph_misses, 2);
}
#[test]
fn colr_v0_layers_and_persistent_cache() {
    let f = font("color.ttf");
    assert_eq!(f.color_info(0, 7).unwrap_err().status, Status::Limit);
    assert_eq!(f.color_palettes(0).unwrap(), (2, 3));
    let layers = f.color_layers(0, 2, 1, 0x00ff_0080).unwrap();
    assert_eq!(
        layers.iter().map(|l| l.color).collect::<Vec<_>>(),
        [0xffff_0080, 0x00ff_ff20, 0x00ff_0080]
    );
    assert_eq!(
        f.color_layers(0, 2, 2, 0).unwrap_err().status,
        Status::Argument
    );
    assert_eq!(
        f.color_layers(0, 7, 0, 0).unwrap_err().status,
        Status::Limit
    );
    let mut g = glyph(2);
    g.x = 10.;
    g.baseline = 100.;
    g.color = 0x00ff_00ff;
    let p = page(&f, g);
    let b = render_page_color(&p, None, 0).unwrap();
    for (x, y, rgba) in [
        (15, 85, 0xff00_00ff_u32),
        (35, 65, 0x7f00_80ff),
        (45, 60, 0x00ff_00ff),
        (85, 25, 0x7f7f_ffff),
    ] {
        assert_eq!(b.pixel_rgba(x, y), Some(rgba.to_be_bytes()), "at ({x},{y})");
    }
    let cold = f.cache_stats();
    let gray = render_page(&p, None, 0).unwrap();
    let warm = f.cache_stats();
    assert_eq!(gray.channels, 1);
    assert!(warm.glyph_hits > cold.glyph_hits);
    assert_eq!(warm.glyph_requests, warm.glyph_hits + warm.glyph_misses);
    for (a, b) in gray.pixels.iter().zip(b.to_gray().unwrap().pixels) {
        assert!(a.abs_diff(b) <= 1);
    }
}
#[test]
fn invalid_glyphs_report_font_errors_before_falling_back_to_blank_ink() {
    for (name, ids) in [
        ("bitmap.ttf", &[8_u32][..]),
        ("cbdt.ttf", &[1, 8, 9]),
        ("emoji.ttf", &[1, 8, 9]),
        ("color.ttf", &[8, 9]),
        ("colrv1.ttf", &[48]),
    ] {
        let f = font(name);
        for &id in ids {
            let mut g = glyph(id);
            g.size = 24.;
            assert_eq!(
                render(&f, g).unwrap_err().status,
                Status::Font,
                "{name} {id}"
            );
        }
    }
    let f = font("colrv1.ttf");
    assert_eq!(f.color_info(0, 48).unwrap_err().status, Status::Font);
}

#[test]
fn colr_v1_solid_gradients_transforms_and_composites() {
    let f = font("colrv1.ttf");
    assert_eq!(
        f.color_info(0, 38).unwrap().clip_box,
        Some([100., 100., 700., 700.])
    );
    for (id, x, y, c, t) in [
        (7, 250, 150, [255, 0, 0], 0),
        (9, 250, 150, [127, 255, 127], 1),
        (10, 270, 150, [0, 0, 255], 0),
        (11, 260, 160, [127, 0, 127], 2),
        (12, 230, 150, [255, 67, 0], 3),
        (13, 250, 150, [255, 194, 0], 3),
        (14, 270, 180, [255, 198, 0], 4),
        (15, 230, 150, [255, 25, 25], 3),
        (16, 250, 150, [61, 0, 194], 4),
        (17, 296, 160, [44, 44, 211], 10),
        (18, 270, 160, [255, 134, 0], 6),
        (19, 280, 160, [2, 2, 253], 6),
        (20, 290, 150, [255, 0, 0], 0),
        (21, 240, 180, [255, 0, 0], 0),
        (22, 260, 160, [255, 0, 0], 0),
        (23, 240, 180, [255, 0, 0], 0),
        (24, 180, 180, [255, 0, 0], 0),
        (25, 260, 180, [255, 0, 0], 0),
        (26, 280, 150, [255, 0, 0], 0),
        (27, 250, 190, [255, 0, 0], 0),
        (28, 225, 190, [255, 0, 0], 0),
        (29, 250, 170, [255, 0, 0], 0),
        (30, 250, 150, [255, 0, 0], 0),
        (31, 250, 150, [0, 0, 255], 0),
        (32, 250, 150, [0, 0, 0], 0),
        (33, 250, 150, [255, 0, 255], 0),
        (34, 250, 150, [0, 255, 0], 0),
        (38, 225, 160, [255; 3], 0),
        (39, 240, 160, [255, 131, 0], 4),
        (40, 280, 160, [255, 9, 0], 10),
    ] {
        sample(&f, id, x, y, c, t);
    }
    for id in [36, 37] {
        assert_eq!(
            render(&f, glyph(id))
                .err()
                .unwrap_or_else(|| panic!("unexpectedly accepted glyph {id}"))
                .status,
            Status::Unsupported
        );
    }
    for (weight, pink) in [(400., 191), (900., 64)] {
        let f = Arc::new(
            FontSet::create_variable(
                &[FontInput::from_vec(bytes("colrv1-var.ttf"), 0)],
                &[FontCoordinate {
                    font_index: 0,
                    tag: u32::from_be_bytes(*b"wght"),
                    value: weight,
                }],
            )
            .unwrap(),
        );
        assert!(f.color_info(0, 3).unwrap().variable);
        sample(&f, 3, 250, 150, [255, pink, pink], 2);
    }
}

fn be(data: &[u8], at: usize, len: usize) -> usize {
    data[at..at + len]
        .iter()
        .fold(0, |value, &b| value << 8 | usize::from(b))
}
/// Position of the COLR v1 root paint of `glyph`.
fn root_paint(data: &[u8], glyph: usize) -> usize {
    let tables = be(data, 4, 2);
    let colr = (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|&at| &data[at..at + 4] == b"COLR")
        .map(|at| be(data, at + 8, 4))
        .unwrap();
    let list = colr + be(data, colr + 14, 4);
    (0..be(data, list, 4))
        .map(|i| list + 4 + 6 * i)
        .find(|&at| be(data, at, 2) == glyph)
        .map(|at| list + be(data, at + 2, 4))
        .unwrap()
}
/// Follow the 24-bit offset after the format byte of a paint.
fn child(data: &[u8], paint: usize) -> usize {
    paint + be(data, paint + 1, 3)
}

#[test]
fn a_symbol_only_pdf_font_still_accepts_explicit_glyph_ids() {
    let face = [FontInput::from_vec(bytes("pdf-symbol.ttf"), 0)];
    assert!(matches!(FontSet::create(&face), Err(e) if e.status == Status::Font));
    let font = FontSet::create_glyphs(&face).unwrap();
    assert!(!font.has_glyph(0, 0xf041));
    assert_eq!(font.map_fallback(u32::from('A')), None);
    let outline = font.glyph_outline(0, 2).unwrap();
    assert_eq!(
        outline.first().map(|segment| segment.verb),
        Some(PathVerb::Move)
    );
}

#[test]
fn colr_v1_variable_translations_use_integral_design_units() {
    let data = bytes("colrv1-var.ttf");
    let at = root_paint(&data, 5);
    assert_eq!(data[at], 15); // PaintVarTranslate, 200 units over weights 400..900.
    for (weight, dx) in [
        (401., 0_i16),
        (402., 1),
        (500., 40),
        (700., 120),
        (749., 140),
    ] {
        let mut fixed = data.clone();
        fixed[at] = 14; // PaintTranslate. Keep the child offset and the original brush.
        fixed[at + 4..at + 6].copy_from_slice(&dx.to_be_bytes());
        let instance = |font| {
            Arc::new(
                FontSet::create_variable(
                    &[FontInput::from_vec(font, 0)],
                    &[FontCoordinate {
                        font_index: 0,
                        tag: u32::from_be_bytes(*b"wght"),
                        value: weight,
                    }],
                )
                .unwrap(),
            )
        };
        let variable = instance(data.clone());
        let expected = instance(fixed);
        for size in [17.5, 64.] {
            let g = Glyph {
                size,
                advance: size,
                line_height: size,
                x: 220.25,
                baseline: 200.4,
                ..glyph(5)
            };
            let actual = render(&variable, g).unwrap();
            let reference = render(&expected, g).unwrap();
            assert!(
                actual.pixels == reference.pixels,
                "weight {weight} at {size}px"
            );
        }
    }
}

#[test]
fn colr_v1_limits_paint_and_glyph_paths_independently() {
    let status = |data: Vec<u8>, id: u32| {
        let font = Arc::new(FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap());
        render(&font, glyph(id)).map(|_| ()).map_err(|e| e.status)
    };
    // Count the PaintGlyph and PaintSolid even when the interpreter folds
    // the intervening identity transforms into a single glyph fill.
    for (levels, expected) in [(64, Ok(())), (65, Err(Status::Limit))] {
        let mut data = bytes("colrv1.ttf");
        let root = root_paint(&data, 43);
        data[root..root + 6].copy_from_slice(&[10, 0, 0, 8, 0, 2]);
        let end = root + (levels - 1) * 8;
        data[end..end + 5].copy_from_slice(&[2, 0, 0, 64, 0]);
        assert_eq!(status(data, 43), expected, "{levels} paints");
    }

    // Leading transforms stay on the painter stack, instead of being
    // collapsed into the fill. They share the same 64-paint budget.
    for (count, expected) in [(33, Ok(())), (62, Ok(())), (63, Err(Status::Limit))] {
        let mut data = bytes("colrv1.ttf");
        let end = root_paint(&data, 43) + count * 8;
        data[end..end + 11].copy_from_slice(&[10, 0, 0, 6, 0, 2, 2, 0, 0, 64, 0]);
        assert_eq!(status(data, 43), expected, "{count} translations");
    }

    // PaintColrGlyph chain 14 -> 15 -> ... -> 29 -> 7 (solid glyph).
    let mut data = bytes("colrv1.ttf");
    for gid in 14_u8..=29 {
        let at = root_paint(&data, usize::from(gid));
        let next = if gid == 29 { 7 } else { gid + 1 };
        data[at..at + 3].copy_from_slice(&[11, 0, next]);
    }
    assert_eq!(status(data.clone(), 15), Ok(()), "16 glyphs");
    assert_eq!(status(data.clone(), 14), Err(Status::Limit), "17 glyphs");

    // Both branches of a source-over composite share the same chain.
    // Completing the backdrop must release all 15 nested glyphs.
    let root = root_paint(&data, 43);
    data[root..root + 11].copy_from_slice(&[32, 0, 0, 8, 3, 0, 0, 8, 11, 0, 16]);
    assert_eq!(status(data, 43), Ok(()), "sibling branches");
}

#[test]
fn colr_v1_linear_gradients_keep_the_encoded_axis_and_stops() {
    let make = |data| Arc::new(FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap());
    let original = bytes("colrv1.ttf");
    let paint = |id| child(&original, root_paint(&original, id));

    // The normal third point is perpendicular to the axis in this glyph.
    // Setting it to either endpoint must preserve the entire horizontal ramp.
    let expected = render(&make(original.clone()), glyph(12)).unwrap();
    let linear = paint(12);
    for point in [linear + 8, linear + 12] {
        let mut data = original.clone();
        data[linear + 8..linear + 16].copy_from_slice(&[3, 32, 0, 0, 0, 0, 3, 32]);
        data[point..point + 4].fill(0);
        render(&make(data), glyph(12)).unwrap();
    }
    let mut data = original.clone();
    data[linear + 8..linear + 16].fill(0);
    assert_eq!(
        render(&make(data), glyph(12)).unwrap_err().status,
        Status::Font
    );
    for point in [linear + 4, linear + 8] {
        let mut data = original.clone();
        data.copy_within(point..point + 4, linear + 12);
        let actual = render(&make(data), glyph(12)).unwrap();
        assert!(
            actual.pixels == expected.pixels,
            "collinear point at {point}"
        );
    }

    // A Pad color line with 256 coincident stops is exactly at the limit.
    let line = child(&original, paint(46));
    let mut data = original.clone();
    assert_eq!(be(&data, line + 1, 2), 257);
    data[line + 1..line + 3].copy_from_slice(&256_u16.to_be_bytes());
    let start = line + 3;
    for i in 0..256 {
        data[start + i * 6..start + i * 6 + 2].fill(0);
    }
    let last = start + 255 * 6;
    data[last + 2..last + 4].copy_from_slice(&1_u16.to_be_bytes());
    sample(&make(data), 46, 250, 150, [0, 0, 255], 0);

    // Two coincident colors still form a hard edge for Repeat and Reflect.
    let line = child(&original, paint(16));
    let red = [255, 0, 0];
    let blue = [0, 0, 255];
    for (extend, next) in [(1, red), (2, blue)] {
        let mut data = original.clone();
        data[line] = extend;
        for offset in [line + 3, line + 9] {
            data[offset..offset + 2].copy_from_slice(&0x2000_u16.to_be_bytes());
        }
        let f = make(data);
        sample(&f, 16, 230, 150, red, 0);
        sample(&f, 16, 250, 150, blue, 0);
        sample(&f, 16, 270, 150, next, 0);
    }
}

#[test]
fn colr_v1_damaged_paint_graphs() {
    let original = bytes("colrv1.ttf");
    let status = |id: u32, edit: &dyn Fn(&mut Vec<u8>)| {
        let mut data = original.clone();
        edit(&mut data);
        let font = Arc::new(FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap());
        render(&font, glyph(id)).map(|_| ()).map_err(|e| e.status)
    };
    // PaintGlyph (format 10) wraps a PaintLinearGradient (format 4) with
    // three stops of six bytes each, after an extend byte and a stop count.
    let line = child(&original, child(&original, root_paint(&original, 12)));
    assert_eq!(be(&original, line + 1, 2), 3);
    assert_eq!(status(12, &|_| {}), Ok(()));
    let stop = |index: usize| line + 3 + 6 * index;
    assert_eq!(
        status(12, &|d| d[stop(0)..stop(0) + 2]
            .copy_from_slice(&[0x7f, 0xff])),
        Err(Status::Font),
        "offset above one"
    );
    assert_eq!(
        status(12, &|d| d[stop(0)..stop(0) + 2]
            .copy_from_slice(&[0xc0, 0x00])),
        Err(Status::Font),
        "negative offset"
    );
    assert_eq!(
        status(12, &|d| d[stop(2)..stop(2) + 2]
            .copy_from_slice(&[0x00, 0x00])),
        Err(Status::Font),
        "descending offsets"
    );
    assert_eq!(
        status(12, &|d| d[line + 1..line + 3].fill(0)),
        Err(Status::Font),
        "no stops"
    );
    assert_eq!(
        status(12, &|d| d[line] = 9),
        Err(Status::Font),
        "unknown extend mode"
    );
    assert_eq!(status(46, &|_| {}), Err(Status::Limit), "stop count");
    let solid = root_paint(&original, 7);
    assert_eq!(
        status(7, &|d| d[solid + 1..solid + 4].fill(0xff)),
        Err(Status::Font),
        "child outside the table"
    );
    assert_eq!(
        status(7, &|d| d[solid + 1..solid + 4].fill(0)),
        Err(Status::Font),
        "paint that contains itself"
    );
    let composite = root_paint(&original, 32);
    assert_eq!(
        status(32, &|d| d[composite + 4] = 0xff),
        Err(Status::Unsupported),
        "unknown composite mode"
    );
}

#[test]
fn owned_outlines_and_cancelled_queries() {
    let stop = || true;
    let control = exreader_core::error::Control::with_cancel(&stop);
    for name in [
        "pdf-names.ttf",
        "pdf-unicode.ttf",
        "pdf-cubic.otf",
        "glyph-only.ttf",
    ] {
        let f = FontSet::create_glyphs(&[FontInput::from_vec(bytes(name), 0)]).unwrap();
        let outline = f.glyph_outline(0, 2).unwrap();
        assert!(outline.len() >= 5, "{name} {outline:?}");
        assert_eq!(outline, f.glyph_outline(0, 2).unwrap());
        assert_eq!(
            f.glyph_outline_with_control(0, 2, Some(&control))
                .unwrap_err()
                .status,
            Status::Cancelled
        );
        assert_eq!(
            f.glyph_outline(0, 999_999).unwrap_err().status,
            Status::Argument
        );
        if name == "pdf-names.ttf" {
            let quadratic = f.glyph_outline(0, 3).unwrap();
            let curve = quadratic.iter().find(|s| s.verb == PathVerb::Quad).unwrap();
            assert_eq!(curve.points[0], PathPoint::new(400., 1000.));
            assert_eq!(f.glyph_outline(0, 4).unwrap(), Vec::new());
        }
        drop(f);
        if name != "glyph-only.ttf" {
            assert_eq!(outline[0], PathSegment::move_to(500., 0.));
            let mut canvas = Canvas::create(&CanvasConfig::rgba(12, 12, 0xffff_ffff)).unwrap();
            canvas
                .draw_path(
                    &outline,
                    [0.01, 0., 0., -0.01, 0., 8.],
                    &DrawStyle::default(),
                )
                .unwrap();
            let img = canvas.take().unwrap();
            assert_eq!(img.pixels[6 * 48 + 6 * 4], 0);
            assert_eq!(img.pixels[6 * 48 + 4], 255);
        }
    }
    let f = font("color.ttf");
    assert_eq!(
        f.color_info_with_control(0, 2, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    let calls = std::cell::Cell::new(0);
    let poll = || {
        calls.set(calls.get() + 1);
        calls.get() > 1
    };
    let ctl = exreader_core::error::Control::with_cancel(&poll);
    assert_eq!(
        f.color_layers_with_control(0, 2, 0, 0, Some(&ctl))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    let mut g = glyph(9);
    g.size = 300.;
    assert_eq!(render(&f, g).unwrap_err().status, Status::Limit);
}

#[test]
fn progress_can_cancel_shape_and_page_rendering() {
    use exreader_core::error::{Control, Stage};
    let face = font("../shaping/shaping.ttf");
    let layout = page(&face, glyph(2));
    for stage in [Stage::Shape, Stage::Render] {
        let stopped = std::cell::Cell::new(false);
        let reports = std::cell::Cell::new(0);
        let cancelled = || stopped.get();
        let progress = |s, done, total| {
            assert!(done <= total);
            if s == stage {
                reports.set(reports.get() + 1);
                stopped.set(done > 0);
            }
        };
        let control = Control {
            cancelled: Some(&cancelled),
            progress: Some(&progress),
        };
        let err = if stage == Stage::Shape {
            face.shape(
                0,
                "AV",
                &ShapeOptions {
                    control: Some(&control),
                    ..ShapeOptions::default()
                },
            )
            .unwrap_err()
        } else {
            render_page_ex(&layout, None, 0, 4, Some(&control)).unwrap_err()
        };
        assert_eq!(err.status, Status::Cancelled);
        assert!(reports.get() >= 2);
    }
    assert_eq!(face.cache_stats().shaping_bypasses, 1);
    let first = render_page_color(&layout, None, 0).unwrap();
    let second = render_page_ex(&layout, None, 0, 4, None).unwrap();
    assert_eq!(first.pixels, second.pixels);
}

#[test]
fn named_instances_and_sparse_axis_overrides() {
    let input = FontInput::from_vec(bytes("variable.ttf"), 1 << 16);
    let f = FontSet::create_variable(std::slice::from_ref(&input), &[]).unwrap();
    assert_eq!(f.source(0).unwrap().face_index, 1 << 16);
    let axes = f.axes(0).unwrap();
    assert!((axes[0].value - 900.).abs() < 0.03 && (axes[1].value - 100.).abs() < 0.03);
    let options = ShapeOptions::new(100.);
    let shaped = f.shape(0, "AV", &options).unwrap();
    assert_eq!(shaped[0].glyph, 4);
    assert!((shaped[0].advance_x - 45.).abs() < 0.03 && (shaped[1].advance_x - 55.).abs() < 0.03);
    let wide = FontSet::create_variable(
        &[input],
        &[FontCoordinate {
            font_index: 0,
            tag: u32::from_be_bytes(*b"wdth"),
            value: 150.,
        }],
    )
    .unwrap();
    let shaped = wide.shape(0, "AV", &options).unwrap();
    assert!((shaped[0].advance_x - 69.5).abs() < 0.03 && (shaped[1].advance_x - 80.).abs() < 0.03);
    let v = wide.shape_vertical(0, "V", &options).unwrap();
    assert!((v[0].advance_y + 105.).abs() < 0.03);
    let top = wide
        .glyph_outline(0, 4)
        .unwrap()
        .iter()
        .flat_map(|s| s.points)
        .map(|p| p.y)
        .fold(0., f64::max);
    assert!((top - 600.).abs() < 0.03);
}

#[test]
fn hidden_controls_invalid_arguments_and_layout_tables() {
    let f = font("../shaping/shaping.ttf");
    for s in ["f\u{200c}i", "ب\u{200c}ب", "ب\u{200d}ب"] {
        let glyphs = f.shape(0, s, &ShapeOptions::new(20.)).unwrap();
        assert_eq!(glyphs.len(), 3);
        assert!(glyphs[1].flags & GLYPH_HIDDEN != 0, "{s} {glyphs:?}");
        assert_eq!(glyphs[1].advance_x.to_bits(), 0);
    }
    let line = f.shape(0, "\n", &ShapeOptions::default()).unwrap();
    assert!(line[0].flags & GLYPH_HIDDEN != 0);
    for size in [3., 257., f32::NAN, f32::INFINITY] {
        assert_eq!(
            f.shape(0, "A", &ShapeOptions::new(size))
                .unwrap_err()
                .status,
            Status::Argument
        );
    }
    let input = FontInput::from_vec(bytes("primary.ttf"), 0);
    assert_eq!(
        FontSet::create(&vec![input; 33]).unwrap_err().status,
        Status::Limit
    );
    for name in [
        "broken-gsub",
        "broken-gpos",
        "broken-gdef",
        "broken-mark-sets",
    ] {
        let broken = font(&format!("../shaping/{name}.ttf"));
        assert_eq!(
            broken
                .shape(0, "AV ffi", &ShapeOptions::default())
                .unwrap_err()
                .status,
            Status::Font
        );
    }
}

#[test]
fn full_cluster_coverage_and_variation_selectors() {
    let primary = FontInput::from_vec(bytes("primary.ttf"), 0);
    let mut inputs = vec![primary.clone(); 31];
    inputs.push(FontInput::from_vec(bytes("fallback.ttf"), 0));
    let f = FontSet::create(&inputs).unwrap();
    assert_eq!(
        f.pick_face_for_cluster("a\u{301}", &[], false, false),
        Some(31)
    );
    assert_eq!(
        f.pick_face_for_cluster("A\u{200d}", &[], false, false),
        Some(0)
    );
    let variants = FontInput::from_vec(bytes("uvs.ttf"), 0);
    let f = FontSet::create(&[primary, variants]).unwrap();
    let opts = ShapeOptions::new(100.);
    for (cluster, gid, advance) in [
        ("A\u{fe0f}", 3, 70.),
        ("A\u{fe0e}", 2, 90.),
        ("a\u{fe0f}", 4, 50.),
        ("甲\u{e0100}", 6, 110.),
        ("甲\u{e0101}", 3, 70.),
        ("一\u{e0100}", 6, 110.),
    ] {
        assert_eq!(
            f.pick_face_for_cluster(cluster, &[], false, false),
            Some(1),
            "{cluster}"
        );
        let g = f.shape(1, cluster, &opts).unwrap();
        assert_eq!(g.len(), 1, "{cluster} {g:?}");
        assert_eq!((g[0].glyph, g[0].start, g[0].end), (gid, 0, cluster.len()));
        assert!((g[0].advance_x - advance).abs() < 0.02);
    }
    assert_eq!(
        f.pick_face_for_cluster("A\u{fe0d}", &[], false, false),
        Some(0)
    );
    for cluster in ["A\u{fe0d}", "A\u{fe0f}\u{fe0f}", "\u{fe0f}"] {
        let g = f.shape(1, cluster, &opts).unwrap();
        assert!(
            g.last().unwrap().flags & GLYPH_HIDDEN != 0,
            "{cluster} {g:?}"
        );
    }
}
