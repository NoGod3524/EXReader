// SPDX-License-Identifier: MIT
//! Lines which end in a rewritten spelling. Expected values come from the
//! native library.
use exreader_core::error::Format;
use exreader_reflow::{
    FontSet, HyphenCasePolicy, HyphenPatternInput, Hyphenator, Layout, LayoutConfig, LayoutOptions,
};
use std::{path::Path, sync::Arc};

const NOTO: &str = "bindings/assets/NotoSans-Regular.ttf";
const SIMPLE: &str = "tests/fixtures/fonts/fallback.ttf";

fn layout(font: &str, text: &str, rules: &str, width: f32, css: &str) -> Layout {
    let html = format!("<html lang='en'><body><p>{text}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let input = HyphenPatternInput {
        language: "en".into(),
        patterns: rules.into(),
        left_min: 1,
        right_min: 1,
    };
    let dict = Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Literal).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width,
            height: 300.,
            margin: 0.,
            font_size: 16.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!("p{{hyphens:auto;margin:0;{css}}}")),
        hyphenator: Some(Arc::new(dict)),
        ..LayoutConfig::default()
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let font = Arc::new(FontSet::open(path.join(font)).unwrap());
    Layout::create_ex(&doc, Some(font), &config, None).unwrap()
}

/// Source range and width of each line.
fn lines(page: &Layout) -> Vec<(usize, usize, f32)> {
    let rows = page.lines().iter();
    rows.map(|line| (line.start, line.end, line.width))
        .collect()
}

#[test]
fn deleted_text_stays_selectable_in_a_shaped_font() {
    let rules = "a1b/=,2,1 d1a/dd=a,1,2";
    let page = layout(NOTO, "bbddbbabcddabca", rules, 140., "text-indent:0");
    assert_eq!(lines(&page), [(0, 12, 121.), (12, 15, 17.)]);
    let deleted = &page.glyphs()[13];
    assert_eq!((deleted.start, deleted.end), (12, 13));
    assert_eq!((deleted.codepoint, deleted.advance), (0x200b, 0.));
}

#[test]
fn a_line_with_a_rewritten_ending_is_justified() {
    let rules = "a1a/a=,1,1 b1c/=qq,1,1";
    let css = "text-indent:0;text-align:justify";
    let page = layout(SIMPLE, "dbcdabccddc abca", rules, 158., css);
    assert_eq!(lines(&page), [(0, 6, 84.), (6, 14, 158.), (14, 16, 56.)]);
}

#[test]
fn a_hyphen_planned_for_another_line_still_has_to_fit() {
    let rules = "a1c/א=,1,1 b1d";
    let css = "text-indent:1em;text-align:left";
    let page = layout(SIMPLE, "dacabcd bbddaabab", rules, 118., css);
    let ranges: Vec<_> = lines(&page).iter().map(|l| (l.0, l.1)).collect();
    assert_eq!(ranges, [(0, 2), (2, 8), (8, 10), (10, 17)]);
    assert!(lines(&page).iter().all(|line| line.2 <= 118.));
}
