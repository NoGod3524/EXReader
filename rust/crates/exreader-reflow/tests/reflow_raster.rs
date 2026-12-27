// SPDX-License-Identifier: MIT
//! Raster coverage for fractional page boxes and fallback outlines.
use exreader_core::error::Format;
use exreader_reflow::{BoxKind, FontInput, FontSet, Layout, LayoutConfig, render_page_color};
use std::{path::PathBuf, sync::Arc};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
}

fn fonts(names: &[&str]) -> Arc<FontSet> {
    let inputs = names
        .iter()
        .map(|name| FontInput::from_vec(std::fs::read(fixture(name)).unwrap(), 0))
        .collect::<Vec<_>>();
    Arc::new(FontSet::create(&inputs).unwrap())
}

#[test]
fn picture_uses_ceiling_edges_and_original_sample_origin() {
    let doc = exreader_formats::open(fixture("layout.epub")).unwrap();
    let font = fonts(&["fonts/primary.ttf", "fonts/fallback.ttf"]);
    let layout = Layout::create_ex(
        &doc,
        Some(Arc::clone(&font)),
        &LayoutConfig::default(),
        None,
    )
    .unwrap();
    let b = layout
        .boxes()
        .iter()
        .find(|b| b.kind == BoxKind::Image && b.y.fract() > 0.)
        .unwrap();
    let bitmap = render_page_color(&layout, Some(&font), b.page).unwrap();
    let src = layout.image(b.resource).unwrap();
    let x = b.x.ceil() as u32;
    let top = b.y.ceil() as u32;
    let end = (b.y + b.height).ceil() as u32;
    assert_eq!(bitmap.pixel_rgba(x, top - 1), Some([255; 4]));
    assert_eq!(bitmap.pixel_rgba(x, end), Some([255; 4]));
    for y in [top, end - 1] {
        for col in x..(b.x + b.width).ceil() as u32 {
            let sx = (col as f32 + 0.5 - b.x) / b.width * src.width as f32 - 0.5;
            let sy = (y as f32 + 0.5 - b.y) / b.height * src.height as f32 - 0.5;
            let [red, green, blue, alpha] = exreader_reflow::sample_rgba_bilinear(src, sx, sy);
            let expected = exreader_reflow::composite_pixel(
                [255; 4],
                [red, green, blue],
                f64::from(alpha) / 255.,
                exreader_reflow::BlendMode::Normal,
            );
            assert_eq!(bitmap.pixel_rgba(col, y), Some(expected));
        }
    }
}

#[test]
fn fallback_box_keeps_its_extent_when_grid_fitted() {
    let doc = exreader_formats::open_memory(Format::Html, b"<p>N</p>").unwrap();
    let font = fonts(&["fonts/primary.ttf"]);
    for (size, top, bottom) in [(16., 11, 2), (18., 13, 2), (32., 23, 3)] {
        let mut config = LayoutConfig::default();
        config.page.font_size = size;
        let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
        let glyph = &layout.glyphs()[0];
        assert_eq!(glyph.glyph, 0);
        let bitmap = render_page_color(&layout, Some(&font), 0).unwrap();
        let x = glyph.x.round() as u32 + 1;
        let y = glyph.baseline.round() as u32;
        let ink = (0..bitmap.height)
            .filter(|&row| bitmap.pixel_rgba(x, row) != Some([255; 4]))
            .collect::<Vec<_>>();
        assert_eq!(ink, (y - top..y + bottom).collect::<Vec<_>>());
    }
}

#[test]
fn sheared_stem_uses_subpixel_intersections_before_coverage_rounding() {
    let doc = exreader_formats::open_memory(
        Format::Html,
        b"<p style='font-style:italic;color:black;font-size:24px'>a</p>",
    )
    .unwrap();
    let font = fonts(&["fonts/primary.ttf"]);
    let layout = Layout::create_ex(
        &doc,
        Some(Arc::clone(&font)),
        &LayoutConfig::default(),
        None,
    )
    .unwrap();
    let bitmap = render_page_color(&layout, Some(&font), 0).unwrap();
    let glyph = &layout.glyphs()[0];
    let x = glyph.x.round() as u32;
    let y = glyph.baseline.round() as u32;
    // Opposite edges cross the pixel grid in different scan lines.
    for (col, up, coverage) in [(1, 7, 159), (10, 6, 193)] {
        let shade = 255 - coverage;
        assert_eq!(
            bitmap.pixel_rgba(x + col, y - up),
            Some([shade, shade, shade, 255])
        );
    }
}

#[test]
fn legacy_pairs_adjust_the_pen_after_small_size_scaling() {
    let doc = exreader_formats::open_memory(Format::Txt, b"AV").unwrap();
    let font = fonts(&["fonts/primary.ttf"]);
    for (size, kerning) in [(16., -1.), (20., -2.), (32., -3.)] {
        let mut cfg = LayoutConfig::default();
        cfg.page.font_size = size;
        let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg, None).unwrap();
        let [first, second] = layout.glyphs() else {
            panic!("expected two glyphs")
        };
        assert!((second.x - first.x - first.advance - kerning).abs() < 0.001);
        assert!((layout.lines()[0].width - first.advance - second.advance - kerning).abs() < 0.001);
    }
}

#[test]
fn absolute_leading_is_inherited_as_a_length() {
    let doc = exreader_formats::open_memory(Format::Html,b"<p style='font-size:16px;line-height:34px'>A<span style='font-size:20px'>a</span></p><p style='font-size:16px;line-height:2'>A<span style='font-size:20px'>a</span></p>").unwrap();
    let layout = Layout::create_ex(
        &doc,
        Some(fonts(&["fonts/primary.ttf"])),
        &LayoutConfig::default(),
        None,
    )
    .unwrap();
    let [first, second] = layout.lines() else {
        panic!("expected one line per paragraph")
    };
    assert!((first.height - 34.).abs() < 0.001);
    assert!((second.height - 40.).abs() < 0.001);
}

#[test]
fn split_block_reserves_its_bottom_inset_on_both_fragments() {
    let doc = Arc::new(exreader_formats::open(fixture("layout-padding.epub")).unwrap());
    let mut config = LayoutConfig::default();
    config.page.width = 400.;
    config.page.height = 300.;
    config.page.margin = 20.;
    let font = fonts(&["fonts/primary.ttf", "fonts/fallback.ttf"]);
    let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
    assert_eq!(layout.pages().len(), 2);
    let mut pager = exreader_reflow::Pager::create(doc, Some(font), &config).unwrap();
    for page in layout.pages() {
        let streamed = pager.next(None).unwrap().unwrap();
        assert_eq!(
            (streamed.pages()[0].start, streamed.pages()[0].end),
            (page.start, page.end)
        );
        let [fragment] = streamed.boxes() else {
            panic!("expected one decorated fragment")
        };
        assert!(fragment.start >= page.start && fragment.end <= page.end);
        assert!((fragment.border_width - 2.).abs() < 0.001);
    }
    assert!(pager.next(None).unwrap().is_none());
}

#[test]
fn rust_html_retains_author_styles() {
    let doc = exreader_formats::open(fixture("complex-text.html")).unwrap();
    let layout = Layout::create_ex(
        &doc,
        Some(fonts(&["fonts/primary.ttf"])),
        &LayoutConfig::default(),
        None,
    )
    .unwrap();
    assert!((layout.glyphs()[0].size - 32.).abs() < 0.001);
}

#[test]
fn strips_of_a_border_end_on_their_own_pixels() {
    // The second line of the thin double border ends exactly at the next row.
    let html = "<html><body><p style='border:1px double black;border-right:2px solid blue'>x</p>\
                </body></html>";
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let font = fonts(&["fonts/primary.ttf"]);
    let mut config = LayoutConfig {
        user_css: Some("p{margin:40px 0 0}".to_owned()),
        ..LayoutConfig::default()
    };
    config.page.margin = 0.;
    let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
    let bitmap = render_page_color(&layout, Some(&font), 0).unwrap();
    let dark: Vec<_> = (30..50)
        .filter(|&y| bitmap.pixel_rgba(100, y) == Some([0, 0, 0, 255]))
        .collect();
    assert_eq!(dark, [40]);
}
