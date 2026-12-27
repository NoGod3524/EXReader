// SPDX-License-Identifier: MIT
//! A discretionary spelling can enable display order partway through a paragraph.
use exreader_core::error::Format;
use exreader_reflow::{
    FontSet, Glyph, HyphenCasePolicy, HyphenPatternInput, Hyphenator, Layout, LayoutConfig,
    LayoutOptions, Pager,
};
use std::{path::Path, sync::Arc};

const TEXT: &str = "a&#x200b;aa&#xad;aa&#x200b;a";

fn render(body: &str, rules: &str, width: u32) -> Vec<Glyph> {
    let html = format!("<html lang='en'><body><p>{body}</p></body></html>");
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
    let font = Arc::new(
        FontSet::open(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/fonts/fallback.ttf"),
        )
        .unwrap(),
    );
    let input = HyphenPatternInput {
        language: "en".into(),
        patterns: rules.into(),
        left_min: 2,
        right_min: 2,
    };
    let dict = Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Literal).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 400.,
            height: 40.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!("p{{margin:0;text-indent:0;width:{width}px}}")),
        hyphenator: Some(Arc::new(dict)),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
    let mut pager = Pager::create(doc, Some(font), &config).unwrap();
    let mut seen = Vec::new();
    while let Some(page) = pager.next(None).unwrap() {
        for g in page.glyphs() {
            seen.push((g.start, g.end, g.codepoint, g.bidi_level, g.advance));
        }
    }
    let expected: Vec<_> = layout
        .glyphs()
        .iter()
        .map(|g| (g.start, g.end, g.codepoint, g.bidi_level, g.advance))
        .collect();
    assert_eq!(seen, expected);
    layout.glyphs().to_vec()
}

fn controls(glyphs: &[Glyph]) -> Vec<u32> {
    glyphs
        .iter()
        .filter(|g| g.codepoint == 0x200b)
        .map(|g| g.bidi_level)
        .collect()
}

#[test]
fn only_a_committed_discretionary_spelling_changes_display_order() {
    let rules = "n1t x1y/z=y,1,1";
    let displayed = render(TEXT, rules, 72);
    assert_eq!(
        displayed.iter().map(|g| g.start).collect::<Vec<_>>(),
        [0, 4, 5, 6, 1, 8, 9, 13, 10]
    );
    assert_eq!(controls(&displayed), [u32::MAX, u32::MAX]);
    assert_eq!(displayed[3].codepoint, 0xad);
    assert_eq!((displayed[3].advance, displayed[3].bidi_level), (18., 0));
    assert_ne!(displayed[4].page, displayed[8].page);
    let ordinary = render(TEXT, "n1t", 72);
    assert_eq!(controls(&ordinary), [0, 0]);
    let unbroken = render(TEXT, rules, 126);
    assert_eq!(controls(&unbroken), [0, 0]);
    assert_eq!(unbroken[4].advance, 0.);
}

#[test]
fn display_order_starts_at_the_selected_line_and_stops_at_markup_breaks() {
    let rules = "n1t x1y/z=y,1,1";
    for sep in ["<br/>", "</p><p>"] {
        let text = format!("a&#x200b;a{sep}{TEXT}{sep}a&#x200b;a");
        assert_eq!(
            controls(&render(&text, rules, 72)),
            [0, u32::MAX, u32::MAX, 0]
        );
    }
    let bridged = render("a&#x200b;aaa aaa&#xad;aa&#x200b;a", rules, 72);
    assert_eq!(controls(&bridged), [0, u32::MAX]);
}

#[test]
fn a_deleted_spelling_keeps_its_place_at_the_start_of_the_line() {
    let glyphs = render(
        "<span style='hyphens:auto'>aaaaaaaa</span>",
        ".aaaa1aaaa./=,4,2",
        92,
    );
    let starts: Vec<_> = glyphs.iter().map(|g| (g.start, g.end)).collect();
    let expected = [
        (0, 1),
        (1, 2),
        (2, 3),
        (3, 4),
        (4, 5),
        (5, 6),
        (6, 7),
        (7, 8),
    ];
    assert_eq!(starts, expected);
    assert_eq!((glyphs[4].advance, glyphs[4].codepoint), (0., 0x200b));
}
