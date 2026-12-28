// SPDX-License-Identifier: MIT
//! Width and centering of bold text spanning several host faces.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, GLYPH_BOLD, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

fn centered(text: &str) -> Layout {
    let inputs = [
        include_bytes!("../../../../tests/fixtures/fonts/fallback.ttf").as_slice(),
        include_bytes!("../../../../tests/fixtures/font_manager/cjk-serif-bold.ttf").as_slice(),
        include_bytes!("../../../../tests/fixtures/fonts/cjk-punctuation.ttf").as_slice(),
    ]
    .map(|bytes| FontInput::from_vec(bytes.to_vec(), 0));
    let fonts = Arc::new(FontSet::create(&inputs).unwrap());
    let html = format!("<html><body><p>{text}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 320.,
            height: 240.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some("p{margin:0;text-indent:0;text-align:center;font-weight:bold}".to_owned()),
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(fonts), &config, None).unwrap()
}

#[test]
fn centered_bold_text_uses_ordered_space_widths_and_pair_kerning() {
    let layout = centered("甲“ AV ”乙");
    let glyphs = layout.glyphs();
    let faces: Vec<_> = glyphs.iter().map(|g| g.font_index).collect();
    assert_eq!(faces, [0, 2, 0, 0, 0, 0, 2, 0]);

    // The first face has 0.9 em advances and a -0.3 em AV pair. At 20 ppem
    // the grid-fitted kerning is -5 px. Both regular faces need synthetic weight.
    let strength = 53. / 64.;
    let primary = 18. + strength;
    let quote = 20. + strength;
    let width = 6. * primary + 2. * quote - 5.;
    assert_eq!(glyphs[2].advance, primary);
    assert_eq!(glyphs[5].advance, primary);
    assert_eq!(glyphs[4].x - glyphs[3].x, primary - 5.);
    assert_eq!(layout.lines().len(), 1);
    assert_eq!(layout.lines()[0].width, width);
    assert_eq!(layout.lines()[0].x, (320. - width) / 2.);
}

#[test]
fn native_bold_fallback_keeps_its_own_advance() {
    // Only the bold face covers this character.
    let layout = centered("龍");
    let glyph = &layout.glyphs()[0];
    assert_eq!(glyph.font_index, 1);
    assert_eq!(glyph.flags & GLYPH_BOLD, 0);
    assert_eq!(glyph.advance, 20.);
    assert_eq!(layout.lines()[0].width, 20.);
    assert_eq!(layout.lines()[0].x, 150.);
}

#[test]
fn pairs_are_kerned_at_the_size_which_the_glyphs_are_fitted_to() {
    // At 11.48 pixels the glyphs have 735 / 64 pixels per em.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/fonts/primary.ttf");
    let font = Arc::new(FontSet::open(path).unwrap());
    let doc = exreader_formats::open_memory(Format::Html, b"<p>AV</p>").unwrap();
    for (size, x) in [(11.47, 6.), (11.48, 5.)] {
        let mut config = LayoutConfig {
            user_css: Some("p{margin:0;text-indent:0}".to_owned()),
            ..LayoutConfig::default()
        };
        (config.page.margin, config.page.font_size) = (0., size);
        let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
        assert!((layout.glyphs()[1].x - x).abs() < 0.01, "{size}");
    }
}
