// SPDX-License-Identifier: MIT
//! A narrow CJK stem distinguishes normal grayscale from LCD grid fitting.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, render_page_color};
use std::{path::PathBuf, sync::Arc};

fn stem_font() -> Arc<FontSet> {
    // In this generated fixture the CJK rectangle starts at x=40 and
    // spans 920 design units. Reduce only its xMax and positive x delta
    // to make a 25-unit stem. Leave advances and the Latin glyphs intact.
    const RECT: [u8; 26] = [
        0, 1, 0, 40, 255, 156, 3, 192, 3, 32, 0, 3, 0, 0, 23, 17, 33, 17, 40, 3, 152, 100, 3, 132,
        252, 124,
    ];
    let mut bytes = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts/combine.ttf"),
    )
    .unwrap();
    let matches: Vec<_> = bytes
        .windows(RECT.len())
        .enumerate()
        .filter(|(_, v)| *v == RECT)
        .map(|(at, _)| at)
        .collect();
    let [start] = matches.as_slice() else {
        panic!("expected one CJK glyph")
    };
    let glyph = &mut bytes[*start..][..RECT.len()];
    glyph[6..8].copy_from_slice(&65_i16.to_be_bytes());
    glyph[19..21].copy_from_slice(&25_i16.to_be_bytes());
    Arc::new(FontSet::create(&[FontInput::from_vec(bytes, 0)]).unwrap())
}

#[test]
fn thin_stem_uses_normal_grayscale_and_caches_each_size() {
    let font = stem_font();
    let doc = exreader_formats::open_memory(Format::Txt, "甲".as_bytes()).unwrap();
    // Integrated darkness measured with exr_render_page_ex, channels=4.
    // Summing over the canvas makes the check independent of page origin.
    for (size, darkness) in [(13., 1732u32), (17., 2447), (24., 3976), (36., 7514)] {
        let mut config = LayoutConfig::default();
        config.page.width = 152.;
        config.page.height = 160.;
        config.page.margin = 10.;
        config.page.font_size = size;
        config.page.line_height = 1.3;
        let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
        let before = font.cache_stats();
        let cold = render_page_color(&layout, Some(&font), 0).unwrap();
        let warm = render_page_color(&layout, Some(&font), 0).unwrap();
        assert_eq!(cold.pixels, warm.pixels);
        let ink: u32 = cold
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| u32::from(255 - p[0]))
            .sum();
        assert_eq!(ink, darkness);
        let after = font.cache_stats();
        assert_eq!(after.glyph_misses, before.glyph_misses + 1);
        assert_eq!(after.glyph_hits, before.glyph_hits + 1);
    }
}

#[test]
fn synthetic_styles_keep_normal_fitting_across_sizes() {
    let font = stem_font();
    // Whole-page coverage before eliding the second hint pass. On the
    // narrow stem the raw outline and the fitted one differ visibly.
    for (style, expected) in [
        ("font-weight:bold", [3462u32, 9732, 20520]),
        ("font-style:italic", [1718, 3944, 7467]),
        ("font-weight:bold;font-style:italic", [3457, 9703, 20487]),
    ] {
        let html = format!("<p style='{style}'>甲</p>");
        let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
        for (size, darkness) in [13., 24., 36.].into_iter().zip(expected) {
            let mut config = LayoutConfig::default();
            config.page.width = 152.;
            config.page.height = 160.;
            config.page.margin = 10.;
            config.page.font_size = size;
            config.page.line_height = 1.3;
            let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
            let cold = render_page_color(&layout, Some(&font), 0).unwrap();
            let warm = render_page_color(&layout, Some(&font), 0).unwrap();
            assert_eq!(cold.pixels, warm.pixels);
            let ink: u32 = cold
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| u32::from(255 - p[0]))
                .sum();
            assert_eq!(ink, darkness, "{style} at {size}");
        }
    }
}
