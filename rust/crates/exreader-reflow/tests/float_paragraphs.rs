// SPDX-License-Identifier: MIT

//! Paragraphs which a float interrupts. The lines are those of the native
//! library for the same markup.

use exreader_core::error::Format;
use exreader_reflow::{FontSet, GLYPH_HIDDEN, Glyph, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

const SHAPING: &str = "tests/fixtures/shaping/shaping.ttf";
const CURSIVE: &str = "tests/fixtures/shaping/line-boundary.ttf";
const LATIN: &str = "bindings/assets/NotoSans-Regular.ttf";
const HYPHEN: &str = "tests/fixtures/fonts/latin-hyphen.ttf";
const SOFT_FLOAT: &str = "p{margin:0;text-indent:0}span{float:left;width:40px}";

fn layout(font: &str, width: f32, css: &str, body: &str) -> Layout {
    layout_at(font, [width, 200.], css, body)
}

fn layout_at(font: &str, size: [f32; 2], css: &str, body: &str) -> Layout {
    layout_with_margin(font, size, 0., css, body)
}

fn layout_with_margin(
    font: &str,
    [width, height]: [f32; 2],
    margin: f32,
    css: &str,
    body: &str,
) -> Layout {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let font = Arc::new(FontSet::open(root.join(font)).unwrap());
    let html = format!("<html><body>{body}</body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let doc = Arc::new(doc);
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
    let all = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).unwrap();
    let mut pager = Pager::create(doc, Some(font), &config).unwrap();
    let mut ranges = Vec::new();
    let mut paged = Vec::new();
    while let Some(page) = pager.next(None).unwrap() {
        ranges.extend(page.pages().iter().map(|p| (p.start, p.end)));
        paged.extend((page.lines().iter()).map(|line| (line.start, line.end, line.x, line.y)));
    }
    let full_ranges: Vec<_> = all.pages().iter().map(|p| (p.start, p.end)).collect();
    assert_eq!(ranges, full_ranges);
    let whole = all.lines().iter();
    let whole: Vec<_> = whole
        .map(|line| (line.start, line.end, line.x, line.y))
        .collect();
    assert_eq!(paged, whole);
    all
}

fn check(layout: &Layout, expected: &[(usize, usize, f32, f32)]) {
    let lines = layout.lines();
    assert_eq!(lines.len(), expected.len(), "{lines:?}");
    for (line, &(start, end, x, y)) in lines.iter().zip(expected) {
        assert_eq!((line.start, line.end), (start, end), "{lines:?}");
        assert!((line.x - x).abs() < 0.01, "{lines:?}");
        assert!((line.y - y).abs() < 0.01, "{lines:?}");
    }
}

#[test]
fn the_whole_paragraph_decides_on_its_direction() {
    // The last line starts with a Hebrew letter in a left-to-right paragraph.
    let body = "<p>abc אב <span>xxxxx</span>ג</p>";
    let page = layout(SHAPING, 60., "span{float:right}", body);
    check(
        &page,
        &[(0, 8, 0., 0.), (8, 14, 5., 24.), (14, 16, 0., 48.)],
    );
    // A bracket alone in front of the float belongs to the Hebrew text.
    let body = "<p>)<span>xxxxxx</span>א</p>";
    let page = layout(SHAPING, 60., "span{float:left}", body);
    check(&page, &[(0, 1, 50., 0.), (1, 7, 0., 24.), (7, 9, 50., 48.)]);
}

#[test]
fn a_letter_beside_a_float_needs_room_for_its_final_form() {
    // The initial form fits into the gap, and the isolated one does not.
    let body = "<div style='float:left;width:48.5px'>x</div>بب";
    let page = layout(CURSIVE, 60., "", body);
    check(&page, &[(0, 1, 0., 0.), (2, 6, 37.4, 24.)]);
}

#[test]
fn a_break_in_front_of_all_text_keeps_the_indent_of_a_float() {
    let css = "p{text-indent:20px}b{float:right}";
    let page = layout(SHAPING, 200., css, "<p><b><br>aa bb</b></p>");
    check(&page, &[(0, 5, 150.86, 0.)]);
}

#[test]
fn block_properties_of_an_inline_element_keep_its_letters_joined() {
    for style in ["", "text-indent:3px", "text-align:right", "hyphens:none"] {
        let body = format!("<p>A<span style='{style}'>V</span></p>");
        let page = layout(LATIN, 200., "", &body);
        let advance = page.glyphs()[0].advance;
        assert!((advance - 12.2).abs() < 0.001, "{style} {advance}");
    }
}

#[test]
fn text_behind_a_float_resolves_the_neutrals_in_front_of_it() {
    // The bracket stands between two Latin letters of a Hebrew paragraph.
    let body = "<p>אa (<span>xxxxxxxxx</span>b</p>";
    let page = layout(SHAPING, 100., "span{float:left}", body);
    let line = page.lines()[0];
    let glyphs = &page.glyphs()[line.glyph_start..line.glyph_start + line.glyph_count];
    let order: Vec<_> = glyphs.iter().map(|g| (g.start, g.bidi_level)).collect();
    assert_eq!(order, [(2, 2), (3, 2), (4, 2), (0, 1)]);
}

#[test]
fn a_float_continues_in_front_of_the_text_behind_it() {
    // The empty paragraph already waits when the text moves to a new page.
    let body = "<div style='float:left;width:55px'>a<br>b<br>c<br>d<br>x</div>y<p></p>";
    let page = layout_at(SHAPING, [60., 48.], "", body);
    let lines: Vec<_> = (page.lines().iter())
        .map(|line| (line.start, line.page, line.y))
        .collect();
    assert_eq!(lines[4..], [(8, 2, 0.), (10, 2, 24.)]);
}

#[test]
fn a_float_inside_of_a_float_leaves_both_out_of_the_text() {
    let body = "<p>aa <span>b b<i></i></span></p>";
    let page = layout(SHAPING, 60., "span,i{float:left}", body);
    check(&page, &[(2, 6, 0., 0.), (0, 2, 30., 0.)]);
}

#[test]
fn a_break_and_a_float_in_front_of_all_text_keep_its_indent() {
    let page = layout(LATIN, 200., "b{float:left}", "<p><br><b></b>天地</p>");
    check(&page, &[(0, 6, 40., 0.)]);
}

fn soft_hyphen(page: &Layout) -> &Glyph {
    page.glyphs().iter().find(|g| g.codepoint == 0xad).unwrap()
}

#[test]
fn a_float_displays_the_soft_hyphen_only_when_it_breaks_the_line() {
    let body = "<p>aaa&#xad;<span>x</span>b</p>";
    // The letters and the displayed hyphen each take 10 px. At 60 px
    // the 30 px of pending text cannot share a line with the float.
    let page = layout(HYPHEN, 60., SOFT_FLOAT, body);
    let glyph = soft_hyphen(&page);
    assert_eq!((glyph.start, glyph.end), (3, 5));
    assert_eq!((glyph.advance, glyph.flags), (10., 0));
    let first = &page.lines()[0];
    assert_eq!((first.start, first.end, first.width), (0, 5, 40.));

    for width in [80., 90.] {
        let page = layout(HYPHEN, width, SOFT_FLOAT, body);
        let glyph = soft_hyphen(&page);
        assert_eq!((glyph.start, glyph.end), (3, 5));
        assert_eq!((glyph.advance, glyph.flags), (0., GLYPH_HIDDEN));
    }
}

#[test]
fn a_float_retries_the_unplaced_text_when_the_hyphen_does_not_fit() {
    let exact = layout(HYPHEN, 60., SOFT_FLOAT, "<p>aaaaa&#xad;<span>x</span>b</p>");
    assert_eq!(soft_hyphen(&exact).advance, 10.);
    assert_eq!((exact.lines()[0].end, exact.lines()[0].width), (7, 60.));

    let check = |width, advance, flags, expected: &[(usize, usize, f32)]| {
        let page = layout(
            HYPHEN,
            width,
            SOFT_FLOAT,
            "<p>aaaaaa&#xad;<span>x</span>b</p>",
        );
        let glyph = soft_hyphen(&page);
        assert_eq!((glyph.start, glyph.end), (6, 8));
        assert_eq!((glyph.advance, glyph.flags), (advance, flags), "{width}");
        let lines: Vec<_> = page
            .lines()
            .iter()
            .map(|line| (line.start, line.end, line.width))
            .collect();
        assert_eq!(lines, expected, "{width}");
    };
    for width in [60., 61., 65.] {
        check(
            width,
            0.,
            GLYPH_HIDDEN,
            &[(0, 5, 50.), (8, 9, 10.), (5, 10, 20.)],
        );
    }
    check(
        59.,
        10.,
        0,
        &[(0, 5, 50.), (8, 9, 10.), (5, 8, 20.), (9, 10, 10.)],
    );
    check(70., 10., 0, &[(0, 8, 70.), (8, 9, 10.), (9, 10, 10.)]);
}

#[test]
fn a_float_keeps_the_unplaced_suffix_across_a_page_break() {
    let body = "<p>aaaaaa&#xad;<span>x</span>b</p>";
    // Keep exactly 60 x 24 px of usable space on a valid 32 px page.
    let page = layout_with_margin(HYPHEN, [68., 32.], 4., SOFT_FLOAT, body);
    assert_eq!(page.pages().len(), 2);
    let lines: Vec<_> = page
        .lines()
        .iter()
        .map(|line| (line.page, line.start, line.end))
        .collect();
    assert_eq!(lines, [(0, 0, 5), (1, 8, 9), (1, 5, 10)]);
    let glyph = soft_hyphen(&page);
    assert_eq!(
        (glyph.page, glyph.advance, glyph.flags),
        (1, 0., GLYPH_HIDDEN)
    );
}

#[test]
fn paragraph_ends_and_forced_breaks_keep_soft_hyphens_hidden() {
    for body in [
        "<p>aaa&#xad;</p><p>b</p>",
        "<p>aaa&#xad;<br/>b</p>",
        "<p>aaa&#xad;<br/><span>x</span>b</p>",
        "<p style='hyphens:none'>aaa&#xad;<span>x</span>b</p>",
        "<p>aaa&#xad;&#x200b;<span>x</span>b</p>",
    ] {
        let page = layout(HYPHEN, 60., SOFT_FLOAT, body);
        let glyph = soft_hyphen(&page);
        assert_eq!((glyph.advance, glyph.flags), (0., GLYPH_HIDDEN), "{body}");
    }
}

#[test]
fn a_break_behind_a_float_does_not_add_the_float_to_its_line() {
    let page = layout(LATIN, 200., SOFT_FLOAT, "<p>A<span>B</span><br/>C</p>");
    let ranges: Vec<_> = page.lines().iter().map(|l| (l.start, l.end)).collect();
    assert_eq!(ranges, [(1, 2), (0, 1), (3, 4)]);
}

#[test]
fn a_float_never_lands_in_front_of_the_text_before_it() {
    // The first float continues on the second page and fills its width there,
    // so the text in front of the second float cannot stay beside it.
    let body = format!(
        "<div style=\"float:right\">{}</div>mm <span style=\"float:left\">bbbbbbbbbbbb bb</span> cc cc cc",
        "aaaa ".repeat(32)
    );
    let page = layout(LATIN, 150., "", &body);
    let letters = |letter: char| {
        let glyphs = page.glyphs().iter();
        glyphs.filter(move |g| g.codepoint == u32::from(letter))
    };
    let text = letters('m').map(|g| g.page).max().expect("text");
    let float = letters('b').map(|g| g.page).min().expect("float");
    assert!(float >= text, "float on page {float}, text on page {text}");
}

#[test]
fn waiting_for_a_float_does_not_advance_the_unfinished_line() {
    // The ten pixels beside X cannot fit W. Y belongs just below X,
    // before the line containing W gets its own position.
    let body = r#"<span style="float:right;height:40px">X</span>W<span style="float:left;height:60px">Y</span>"#;
    let horizontal = layout_at(LATIN, [200., 180.], "span{width:190px}", body);
    check(
        &horizontal,
        &[(0, 1, 10., 0.), (2, 3, 0., 40.), (1, 2, 0., 100.)],
    );

    let css = "html{writing-mode:vertical-rl}span{height:190px}";
    let vertical = layout_at(LATIN, [180., 200.], css, &body.replace("height", "width"));
    check(
        &vertical,
        &[(0, 1, 152., 10.), (2, 3, 112., 0.), (1, 2, 52., 0.)],
    );
}

#[test]
fn a_resumed_float_keeps_its_percentage_basis_for_nested_floats() {
    // Y is first encountered on page two. The padding of Z on that
    // page must not change the size of its preceding sibling's contents.
    let body =
        r#"<div><span style="height:90%">X</span><span style="height:25%">Y</span></div><p>Z</p>"#;
    let css = "div{float:right;width:190px}span{float:left;width:190px}p{margin:0;padding:20px}";
    let horizontal = layout_at(LATIN, [200., 320.], css, body);
    assert_eq!(horizontal.lines()[2].page, 1);
    assert_eq!(horizontal.lines()[2].y, 80.);

    let css = format!(
        "html{{writing-mode:vertical-lr}}{}",
        css.replace("width", "height")
    );
    let vertical = layout_at(LATIN, [320., 200.], &css, &body.replace("height", "width"));
    assert_eq!(vertical.lines()[2].page, 1);
    assert_eq!(vertical.lines()[2].x, 80.);
}

#[test]
fn continued_floats_include_the_shaped_run_in_page_ranges() {
    let ranges = |height, text: &str| {
        let body = format!("<span>{text}</span>");
        let page = layout_at(LATIN, [200., height], "span{float:right;width:20px}", &body);
        page.pages()
            .iter()
            .map(|p| (p.start, p.end))
            .collect::<Vec<_>>()
    };
    // The first slice paints three letters. On the next page the
    // shaper has read the entire word, including letters painted later.
    assert_eq!(ranges(90., "XXXXXXXXX"), [(0, 3), (3, 9), (6, 9)]);
    // Reading stops at the scalar that starts the next shaping run.
    let words = ranges(90., "ABC DEF GHI JK LMNO PQRS");
    assert_eq!(&words[..3], [(0, 4), (4, 9), (8, 13)]);
    // The first scalar of the following ffi ligature ends at byte 12.
    let ligatures = ranges(60., "W fi fi fi ffi ffi XXXXXX");
    assert_eq!(ligatures[1], (5, 12));
}

#[test]
fn a_row_can_defer_a_pending_line_and_its_float_together() {
    let body = concat!(
        "<table><tr><td>W<br/>W</td></tr>",
        r#"<tr><td>A<span style="float:left;width:40px">Z</span>B</td>"#,
        "<td>W</td></tr></table>",
    );
    // The first row leaves 16 pixels. Neither A nor Z fits, but the
    // unbroken line fits on a fresh page, so the cell can be retried.
    let page = layout_at(LATIN, [300., 72.], "table{margin:0}td{padding:0}", body);
    let letters: Vec<_> = page
        .glyphs()
        .iter()
        .filter_map(|g| {
            let ch = char::from_u32(g.codepoint)?;
            matches!(ch, 'A' | 'Z' | 'B').then_some((ch, g.page))
        })
        .collect();
    assert_eq!(letters, [('A', 1), ('Z', 1), ('B', 2)]);
}

#[test]
fn centering_a_tall_row_measures_its_float_inside_the_table_border() {
    let body = concat!(
        r#"<span style="float:right;height:40px;width:80px">A</span>"#,
        r#"<table><tr><td style="vertical-align:middle">X</td>"#,
        r#"<td><span style="float:left;height:25%;width:35px">Z</span>"#,
        "Y<br/>Y<br/>Y<br/>Y<br/>Y<br/>Y</td></tr></table>",
    );
    let css = "table{border:4px solid}td{padding:0}";
    let horizontal = layout_at(LATIN, [320., 200.], css, body);
    assert_eq!(horizontal.pages().len(), 2);
    // The row is measured without breaks, then painted in two fragments.
    // The bottom border subtracts four pixels from the measurement basis.
    assert_eq!(horizontal.lines()[1].y, 98.5, "{:?}", horizontal.lines());
    assert_eq!(horizontal.lines()[3].y, 54.);
}

#[test]
fn letters_around_a_float_kern_with_each_other() {
    let advance = |body: &str| {
        let page = layout(LATIN, 400., "p{margin:0}span{float:right}", body);
        let glyphs = page.glyphs();
        let first = glyphs.iter().find(|g| g.codepoint == u32::from('A'));
        let second = glyphs.iter().find(|g| g.codepoint == u32::from('V'));
        let (first, second) = (first.unwrap(), second.unwrap());
        (first.advance, second.start, second.end)
    };
    let (joined, ..) = advance("<p>AV</p>");
    let (apart, start, end) = advance("<p>A<span>zz</span>V</p>");
    assert_eq!(apart, joined);
    // The offsets still skip the text of the float.
    assert_eq!((start, end), (3, 4));
}
