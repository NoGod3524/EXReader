// SPDX-License-Identifier: MIT
//! Order, spacing and shaping of finished lines. Expected values come from
//! the native library.
use exreader_core::error::Format;
use exreader_reflow::{BlockKind, FontSet, Layout, LayoutConfig, LayoutOptions};
use std::{path::Path, sync::Arc};

const NOTO: &str = "bindings/assets/NotoSans-Regular.ttf";

fn layout(font: &str, format: Format, text: &str, css: &str, page: [f32; 3]) -> Layout {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let doc = exreader_formats::open_memory(format, text.as_bytes()).unwrap();
    let [width, height, margin] = page;
    let config = LayoutConfig {
        page: LayoutOptions {
            width,
            height,
            margin,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(css.to_owned()),
        ..LayoutConfig::default()
    };
    let font = Arc::new(FontSet::open(root.join(font)).unwrap());
    Layout::create_ex(&doc, Some(font), &config, None).unwrap()
}

fn html(font: &str, text: &str, css: &str, page: [f32; 3]) -> Layout {
    let text = format!("<html><body><p>{text}</p></body></html>");
    layout(font, Format::Html, &text, css, page)
}

#[test]
fn hidden_characters_do_not_interrupt_justified_gaps() {
    let css = "p{direction:rtl;text-align:justify;margin:4px 0;text-indent:1em}";
    let page = html(NOTO, "文。&#xad;甲カナTo19", css, [160., 300., 20.]);
    let line = page.lines()[0];
    let glyphs = &page.glyphs()[line.glyph_start..][..line.glyph_count];
    let xs: Vec<_> = glyphs.iter().map(|g| g.x).collect();
    assert_eq!(xs, [20., 52., 84., 96., 108., 120.]);
    assert_eq!(glyphs[5].codepoint, 0xad);
}

#[test]
fn any_white_space_at_the_end_of_a_line_has_the_paragraph_level() {
    let css = "p{text-align:right;margin:1em 0;text-indent:2em}";
    let page = html(NOTO, "b\u{5d1}\u{2009}1e", css, [120., 300., 20.]);
    let order: Vec<_> = page.glyphs()[..3].iter().map(|g| g.start).collect();
    assert_eq!(order, [0, 1, 3]);
    assert_eq!(page.glyphs()[2].bidi_level, 0);
}

#[test]
fn upright_text_is_shaped_again_on_both_sides_of_a_line_break() {
    // Only Han text selects the vertical alternate of the comma.
    let font = "tests/fixtures/fonts/vertical-hani.ttf";
    let css = "html{writing-mode:vertical-lr}p{margin:0;text-indent:2em}";
    for (height, ids) in [(80., [6, 4]), (300., [9, 4])] {
        let page = html(font, "，甲", css, [400., height, 20.]);
        let glyphs: Vec<_> = page.glyphs().iter().map(|g| g.glyph).collect();
        assert_eq!(glyphs, ids);
    }
}

#[test]
fn a_mark_in_a_column_follows_the_origin_of_its_base() {
    let css = "html{writing-mode:vertical-rl}p{margin:0;text-orientation:upright}";
    let page = html(NOTO, "e\u{301}", css, [400., 300., 0.]);
    let mark = &page.glyphs()[1];
    assert!((mark.offset_x - 11.14).abs() < 0.01);
    assert!((mark.offset_y + 7.).abs() < 0.01);
}

#[test]
fn titles_in_neighbouring_nodes_are_separate_lines() {
    let text = "<FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0'><body><section>\
                <p><emphasis>第一章</emphasis>第二章</p></section></body></FictionBook>";
    let page = layout(NOTO, Format::Fb2, text, "", [120., 300., 0.]);
    let lines: Vec<_> = page
        .lines()
        .iter()
        .map(|l| (l.page, l.start, l.end))
        .collect();
    assert_eq!(lines, [(0, 0, 9), (1, 9, 18)]);
    assert!(page.blocks().iter().all(|b| b.kind == BlockKind::Title));
}

#[test]
fn text_behind_a_raw_title_has_its_own_spacing() {
    // The Han title does not select East Asian spacing for the line below.
    let text = "<FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0'><body><section>\
                <p><emphasis>第一章</emphasis>tonaffluent AV</p></section></body></FictionBook>";
    let css = "p{text-align:justify;margin:0;text-indent:0}";
    let page = layout(NOTO, Format::Fb2, text, css, [150., 300., 20.]);
    let widths: Vec<_> = page.lines()[..2].iter().map(|l| l.width).collect();
    assert_eq!(widths, [36., 110.]);
}

#[test]
fn a_cell_gives_the_space_of_a_leading_pair_of_marks() {
    let font = "tests/fixtures/fonts/cjk-punctuation.ttf";
    let text = "<html><body><table><tr><td>「」书</td></tr></table></body></html>";
    let page = layout(font, Format::Html, text, "td{padding:0}", [400., 300., 0.]);
    let advances: Vec<_> = page.glyphs().iter().map(|g| g.advance).collect();
    assert_eq!(advances, [10., 10., 20.]);
    assert_eq!(page.lines()[0].width, 40.);
}

#[test]
fn a_bracket_without_its_mirrored_form_is_missing() {
    let font = "tests/fixtures/fonts/vertical-hani.ttf";
    let css = "p{direction:rtl;margin:0;text-indent:0}";
    let page = html(font, "《甲", css, [400., 300., 0.]);
    let ids: Vec<_> = page.glyphs().iter().map(|g| g.glyph).collect();
    assert_eq!(ids, [4, 0]);
}

#[test]
fn ruby_notes_keep_a_minimum_size() {
    let css = "p{font-size:6px}";
    let page = html(NOTO, "<ruby>a<rt>b</rt></ruby>", css, [200., 200., 0.]);
    let mut sizes: Vec<_> = page.glyphs().iter().map(|g| g.size).collect();
    sizes.sort_by(f32::total_cmp);
    assert_eq!(sizes, [4., 6.]);
}

#[test]
fn a_line_without_visible_text_has_no_exact_position() {
    let css = "p{margin:0;text-indent:0}";
    let text = "a<br/>b&#x200b;<br/>&#x200b;<br/>c";
    let page = html(NOTO, text, css, [200., 200., 0.]);
    let hits = page.lines().iter().map(|line| {
        let hit = page.hit_test_exact(7, 0, line.x, line.y + 1.);
        hit.map(|hit| (hit.part, hit.offset))
    });
    let expected = [Some((7, 0)), Some((7, 2)), None, Some((7, 11))];
    assert_eq!(hits.collect::<Vec<_>>(), expected);
}

#[test]
fn text_continued_beside_a_float_breaks_as_in_its_paragraph() {
    let css = "p{margin:0}strong{float:right}";
    let flag = |text: &str, at: usize| {
        let text = format!(
            "<FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0'><body><section>\
             <p>{text}</p></section></body></FictionBook>"
        );
        let page = layout(NOTO, Format::Fb2, &text, css, [160., 300., 0.]);
        let glyph = page.glyphs().iter().find(|g| g.start == at);
        glyph.unwrap().boundaries
    };
    // A break behind a hyphen depends on the letter in front of it.
    assert_eq!(flag("Vfi A19 well-knowneo<strong>x</strong>", 13), 3);
    // A raw title does not reach the text behind it.
    let text = "第一章<strong>x</strong><emphasis>，y</emphasis>";
    assert_eq!(flag(text, 10), 1);
}
