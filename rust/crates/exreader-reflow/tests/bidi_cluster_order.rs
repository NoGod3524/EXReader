// SPDX-License-Identifier: MIT
//! Bidi visual order is applied to whole clusters, including sideways text.
use exreader_core::error::Format;
use exreader_reflow::text::{GLYPH_HIDDEN, GLYPH_SIDEWAYS, GLYPH_VERTICAL};
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, LayoutOptions};
use std::{path::Path, sync::Arc};

fn typeset(text: &str, writing_mode: &str) -> Layout {
    with_fonts(text, writing_mode, 260., &["shaping/shaping.ttf"])
}

fn with_fonts(text: &str, writing_mode: &str, width: f32, fixtures: &[&str]) -> Layout {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    let inputs = fixtures
        .iter()
        .map(|file| FontInput::from_vec(std::fs::read(root.join(file)).unwrap(), 0))
        .collect::<Vec<_>>();
    let font = FontSet::create(&inputs).unwrap();
    let html = format!("<html><body><p>{text}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 260.,
            height: 360.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!(
            "html{{writing-mode:{writing_mode}}}p{{margin:0;text-indent:0;width:{width}px}}"
        )),
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(Arc::new(font)), &config, None).unwrap()
}

#[test]
fn rtl_reverses_clusters_but_keeps_the_mark_after_its_base() {
    let layout = typeset("\u{628}\u{64e}\u{628}", "horizontal-tb");
    let g = layout.glyphs();
    assert_eq!(g.len(), 3);
    // The native engine paints the final beh, then initial beh and its fatha.
    assert_eq!([g[0].glyph, g[1].glyph, g[2].glyph], [22, 20, 33]);
    assert_eq!((g[0].cluster_start, g[0].cluster_end), (4, 6));
    for mark in &g[1..] {
        assert_eq!((mark.cluster_start, mark.cluster_end), (0, 4));
        assert_eq!(mark.bidi_level, 1);
    }
    assert_eq!(g[2].boundaries, 0);
    assert_eq!(g[2].advance, 0.);
    assert!((g[2].x - g[1].x - g[1].advance).abs() < 0.02);
    assert!((g[2].offset_x + 6.).abs() < 0.02);
    assert!((g[2].offset_y - 12.).abs() < 0.02);
}

#[test]
fn sideways_rtl_mirrors_the_glyph_once_and_preserves_logical_bytes() {
    let opening = typeset("(", "horizontal-tb").glyphs()[0].glyph;
    let closing = typeset(")", "horizontal-tb").glyphs()[0].glyph;
    assert_ne!(opening, closing);
    for mode in ["vertical-lr", "vertical-rl"] {
        let layout = typeset("\u{628})", mode);
        let g = layout.glyphs();
        assert_eq!(g.len(), 2);
        let bracket = &g[0];
        assert_eq!(bracket.glyph, opening);
        assert_eq!(bracket.codepoint, u32::from(')'));
        assert_eq!((bracket.start, bracket.end), (2, 3));
        assert_eq!(bracket.bidi_level, 1);
        assert_ne!(bracket.flags & GLYPH_SIDEWAYS, 0);
        assert_ne!(bracket.flags & GLYPH_VERTICAL, 0);
        let upright_line = typeset(")", mode);
        assert_eq!(upright_line.glyphs()[0].glyph, closing);
    }
}

#[test]
fn hidden_soft_hyphen_does_not_adopt_the_fallback_face() {
    let layout = with_fonts(
        "<br/>\u{628}&#xad;\u{627}",
        "horizontal-tb",
        260.,
        &["fonts/latin-hyphen.ttf", "shaping/shaping.ttf"],
    );
    let g = layout.glyphs();
    assert_eq!(g.len(), 3);
    assert_eq!((g[0].glyph, g[0].font_index), (30, 1));
    assert_eq!((g[1].glyph, g[1].font_index), (20, 1));
    let hidden = &g[2];
    assert_eq!((hidden.start, hidden.end), (2, 4));
    assert_eq!(hidden.codepoint, 0xad);
    assert_eq!((hidden.glyph, hidden.font_index), (0, 0));
    assert_eq!(hidden.bidi_level, u32::MAX);
    assert_ne!(hidden.flags & GLYPH_HIDDEN, 0);
    assert_eq!(hidden.advance, 0.);
}

#[test]
fn invisible_controls_retain_the_original_font_across_fallback_runs() {
    let fonts = [
        "fonts/latin-hyphen.ttf",
        "../../bindings/assets/NotoSans-Regular.ttf",
    ];
    for (entity, cp, expected_glyph, bidi_level) in [
        ("&#xad;", 0xad, 0, 0),
        ("&#x200b;", 0x200b, 0, 0),
        ("&#x202c;", 0x202c, 1539, u32::MAX),
    ] {
        let text = format!("é{entity}é");
        let layout = with_fonts(&text, "horizontal-tb", 260., &fonts);
        let glyphs = layout.glyphs();
        assert_eq!(glyphs.len(), 3);
        for g in glyphs.iter().filter(|g| g.codepoint == 0xe9) {
            assert_eq!((g.font_index, g.glyph), (1, 171));
        }
        let g = glyphs.iter().find(|g| g.codepoint == cp).unwrap();
        assert_eq!((g.font_index, g.glyph), (0, expected_glyph), "{entity}");
        assert_eq!(g.bidi_level, bidi_level);
        assert_eq!(g.advance, 0.);
        assert_ne!(g.flags & GLYPH_HIDDEN, 0);
    }
}

#[test]
fn zero_width_space_keeps_its_own_glyph_after_a_line_break() {
    for (width, lines) in [(12., 2), (40., 1)] {
        let layout = with_fonts(
            "AV&#x200b;",
            "horizontal-tb",
            width,
            &["shaping/line-boundary.ttf"],
        );
        assert_eq!(layout.lines().len(), lines);
        let g = &layout.glyphs()[2];
        assert_eq!(g.codepoint, 0x200b);
        assert_eq!((g.start, g.end), (2, 5));
        assert_eq!(g.glyph, 0);
        assert_ne!(g.flags & GLYPH_HIDDEN, 0);
        assert_eq!(g.advance, 0.);
    }
}
