// SPDX-License-Identifier: MIT
//! Source lines which two ideographic spaces indent, and raw lines of long
//! text nodes. The source indent stays until its paragraph is finished, as in
//! the native `short_indent` test. Other values come from the native library.
use exreader_core::error::Format;
use exreader_reflow::{BlockKind, FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{path::Path, sync::Arc};

fn layout(format: Format, text: &str, css: &str, width: f32, height: f32) -> (Layout, usize) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = path.join("../../../bindings/assets/NotoSans-Regular.ttf");
    let doc = Arc::new(exreader_formats::open_memory(format, text.as_bytes()).unwrap());
    let config = LayoutConfig {
        page: LayoutOptions {
            width,
            height,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(css.to_owned()),
        ..LayoutConfig::default()
    };
    let font = Arc::new(FontSet::open(path).unwrap());
    let whole = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
    let mut pager = Pager::create(doc, Some(font), &config).unwrap();
    let mut lines = 0;
    while let Some(page) = pager.next(None).unwrap() {
        lines += page.lines().len();
    }
    (whole, lines)
}

/// Source range, position and width of each line.
fn lines(body: &str, css: &str, width: f32) -> Vec<(usize, usize, f32, f32)> {
    let text = format!(
        "<FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0'><body><section>\
         {body}</section></body></FictionBook>"
    );
    let (page, count) = layout(Format::Fb2, &text, css, width, 300.);
    assert_eq!(page.lines().len(), count);
    let round = |v: f32| (v * 100.).round() / 100.;
    let rows = page.lines().iter();
    rows.map(|l| (l.start, l.end, round(l.x), round(l.width)))
        .collect()
}

#[test]
fn a_short_line_keeps_the_indent_of_its_source() {
    let css = "p{text-indent:2em;margin:0}";
    let rows = lines("<p>　　甲乙</p><p>　　甲乙丙丁戊己庚辛</p>", css, 160.);
    let expected = [(0, 6, 80., 24.), (7, 25, 80., 80.), (25, 31, 0., 24.)];
    assert_eq!(rows, expected);
    // Text of another node on the same line does not remove it.
    let rows = lines("<p>　　甲<b>乙</b></p>", "p{text-indent:0;margin:0}", 160.);
    assert_eq!(rows, [(0, 6, 40., 24.83)]);
}

#[test]
fn a_cell_measures_the_indent_of_every_raw_line() {
    let body = "<table><tr><td>　　甲乙\n　　丙丁 戊</td><td>x</td></tr></table>";
    let rows = lines(body, "td{padding:0}", 300.);
    let expected = [(0, 6, 40., 24.), (6, 15, 40., 36.), (16, 17, 76., 11.)];
    assert_eq!(rows, expected);
}

#[test]
fn plain_text_keeps_its_ideographic_spaces_in_the_first_line() {
    let (page, _) = layout(Format::Txt, "　　甲乙\n乙丙", "p{margin:0}", 300., 300.);
    let rows: Vec<_> = page
        .lines()
        .iter()
        .map(|l| (l.start, l.end, l.x, l.width))
        .collect();
    assert_eq!(rows, [(0, 12, 40., 48.), (13, 19, 40., 24.)]);
}

#[test]
fn raw_lines_of_a_long_text_node_keep_their_kind_and_indent() {
    let body = "　　甲乙丙丁戊己\n第一章\n普通\n".repeat(150);
    let text = format!(
        "<FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0'><body><section>\
         <p>{body}</p></section></body></FictionBook>"
    );
    let (page, count) = layout(Format::Fb2, &text, "p{margin:0}", 130., 2000.);
    assert_eq!((page.lines().len(), count), (450, 450));
    for (i, rows) in page.lines().chunks(3).enumerate() {
        let at = i * 33;
        let rows: Vec<_> = rows.iter().map(|l| (l.start, l.page, l.x)).collect();
        let expected = [(at, i, 40.), (at + 18, i + 1, 0.), (at + 27, i + 1, 40.)];
        assert_eq!(rows, expected);
    }
    let titles = page.blocks().iter();
    let titles = titles.filter(|b| b.kind == BlockKind::Title).count();
    assert_eq!(titles, 150);
    assert_eq!(page.blocks().last().unwrap().chapter_index, 151);
}

#[test]
fn a_line_held_in_front_of_a_float_keeps_its_raw_line() {
    let css = "strong{float:right}p{text-indent:0;margin:0}";
    let rows = lines("<p>第一章\n　　ab<strong>x</strong>c</p>", css, 160.);
    let starts: Vec<_> = rows.iter().map(|row| (row.0, row.2)).collect();
    assert!(starts.contains(&(0, 0.)), "{starts:?}");
    assert!(starts.contains(&(10, 40.)), "{starts:?}");
    assert_eq!(starts.len(), 3);
}
