// SPDX-License-Identifier: MIT
//! Lines which end at a soft or dictionary hyphen. The expected values are
//! those of the native library for the same documents.
use exreader_core::error::Format;
use exreader_reflow::{
    FontInput, FontSet, GLYPH_GENERATED, Glyph, HyphenCasePolicy, HyphenPatternInput, Hyphenator,
    Layout, LayoutConfig, LayoutOptions,
};
use std::sync::Arc;

const FALLBACK: &str = "fonts/fallback.ttf";
const SHAPING: &str = "shaping/shaping.ttf";

fn layout(font: &str, size: f32, hyphenator: Option<Hyphenator>, css: &str, body: &str) -> Layout {
    layout_in(&[font], size, hyphenator, css, body)
}

fn layout_in(
    fonts: &[&str],
    size: f32,
    hyphenator: Option<Hyphenator>,
    css: &str,
    body: &str,
) -> Layout {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    let read = |font| FontInput::from_vec(std::fs::read(root.join(font)).unwrap(), 0);
    let inputs: Vec<_> = fonts.iter().map(read).collect();
    let html = format!("<html lang='en'><body>{body}</body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 400.,
            height: 800.,
            margin: 0.,
            font_size: size,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!("p{{margin:0;text-indent:0}}{css}")),
        hyphenator: hyphenator.map(Arc::new),
        ..LayoutConfig::default()
    };
    let fonts = Arc::new(FontSet::create(&inputs).unwrap());
    Layout::create_ex(&doc, Some(fonts), &config, None).unwrap()
}

fn lines(layout: &Layout) -> Vec<(usize, usize, f32)> {
    let lines = layout.lines().iter();
    lines.map(|l| (l.start, l.end, l.width)).collect()
}

fn at(layout: &Layout, start: usize) -> Glyph {
    let mut glyphs = layout.glyphs().iter();
    *glyphs.find(|g| g.start == start).unwrap()
}

#[test]
fn a_soft_hyphen_which_does_not_fit_leaves_the_break() {
    // Seven advances of 18 px fill the line. The hyphen needs another one.
    let text = "<p>aaa aaa\u{ad}aaa</p>";
    let narrow = layout(FALLBACK, 20., None, "p{width:126px}", text);
    assert_eq!(lines(&narrow), [(0, 4, 72.), (4, 12, 108.)]);
    assert_eq!(at(&narrow, 7).advance, 0.);

    let wide = layout(FALLBACK, 20., None, "p{width:144px}", text);
    assert_eq!(lines(&wide), [(0, 9, 144.), (9, 12, 54.)]);
    assert_eq!(at(&wide, 7).advance, 18.);
    assert_eq!(at(&wide, 7).codepoint, 0xad);
}

#[test]
fn the_dictionary_cannot_replace_a_soft_hyphen_which_does_not_fit() {
    let css = "p{width:85px;hyphens:auto}";
    let builtin = Hyphenator::builtin(0, 0).unwrap();
    let text = "<p>a hyphena\u{ad}tion</p>";
    let layout = layout(FALLBACK, 10., Some(builtin), css, text);
    assert_eq!(lines(&layout), [(0, 2, 18.), (2, 11, 72.), (11, 15, 36.)]);
}

#[test]
fn a_table_column_is_wide_enough_for_the_soft_hyphen() {
    let long = "a".repeat(15);
    let body = format!(
        "<table><tr><td>aaa\u{ad}aaa</td><td>{long} {long}</td></tr>\
         <tr><td>a</td><td>a</td></tr></table>"
    );
    let css = "table{width:100px;border-spacing:0}td{padding:0}";
    let layout = layout(FALLBACK, 20., None, css, &body);
    // Columns share the declared width in proportion to four advances with the
    // hyphen, and to fifteen.
    assert!((at(&layout, 9).x - 100. * 4. / 19.).abs() < 0.01);
}

#[test]
fn a_displayed_spelling_decides_on_the_boundaries_behind_a_hyphen() {
    let hyphenator = |rules: &str| {
        let input = HyphenPatternInput {
            language: "en".into(),
            patterns: rules.into(),
            left_min: 2,
            right_min: 2,
        };
        Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Literal).unwrap()
    };
    for (rules, boundaries) in [("n1t", 1), ("n1t x1y/z=y,1,1", 3)] {
        let css = "p{width:100px;hyphens:auto}";
        let layout = layout(
            FALLBACK,
            20.,
            Some(hyphenator(rules)),
            css,
            "<p>aantaan</p>",
        );
        assert_eq!(lines(&layout), [(0, 3, 72.), (3, 7, 72.)], "{rules}");
        let glyphs = layout.glyphs();
        assert_eq!(glyphs[3].flags & GLYPH_GENERATED, GLYPH_GENERATED);
        assert_eq!((glyphs[4].start, glyphs[4].boundaries), (3, boundaries));
    }
}

#[test]
fn letters_join_across_a_hidden_soft_hyphen_only() {
    let glyph = |layout: &Layout, start| at(layout, start).glyph;
    // Initial and final forms.
    let hidden = layout(SHAPING, 20., None, "", "<p>ب\u{ad}ب</p>");
    assert_eq!([glyph(&hidden, 0), glyph(&hidden, 4)], [20, 22]);

    // The visible hyphen separates an isolated letter from a new word.
    let shown = layout(SHAPING, 20., None, "p{width:30px}", "<p>ب\u{ad}بب</p>");
    let mut found = lines(&shown);
    found.sort_by_key(|line| line.0);
    assert_eq!(found, [(0, 4, 22.), (4, 8, 24.)]);
    let forms = [0, 4, 6].map(|start| glyph(&shown, start));
    assert_eq!(forms, [19, 20, 22]);
}

#[test]
fn a_shown_hyphen_of_another_font_takes_part_in_the_line_height() {
    let height = |css| {
        let fonts = [SHAPING, "../../bindings/assets/NotoSans-Regular.ttf"];
        let layout = layout_in(&fonts, 14., None, css, "<p>AA\u{ad}AA</p>");
        layout.lines()[0].height
    };
    assert!((height("") - 16.8).abs() < 0.001);
    assert!((height("p{width:25px}") - 20.).abs() < 0.001);
}
