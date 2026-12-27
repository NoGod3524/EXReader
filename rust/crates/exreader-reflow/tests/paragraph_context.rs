// SPDX-License-Identifier: MIT
//! Paragraphs interrupted by floats, hidden text and raw titles. Expected
//! values come from the native library.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{path::Path, sync::Arc};

/// Page, source range, position and width of each line.
fn lines(body: &str, width: f32) -> Vec<(usize, usize, usize, f32, f32, f32)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = path.join("../../../bindings/assets/NotoSans-Regular.ttf");
    let html = format!("<html><body>{body}</body></html>");
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
    let config = LayoutConfig {
        page: LayoutOptions {
            width,
            height: 300.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some("p{margin:0}td{padding:0}".to_owned()),
        ..LayoutConfig::default()
    };
    let font = Arc::new(FontSet::open(path).unwrap());
    let whole = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
    let mut pager = Pager::create(doc, Some(font), &config).unwrap();
    let mut count = 0;
    while let Some(page) = pager.next(None).unwrap() {
        count += page.lines().len();
    }
    assert_eq!(count, whole.lines().len());
    let round = |v: f32| (v * 100.).round() / 100.;
    let rows = whole.lines().iter();
    rows.map(|l| (l.page, l.start, l.end, round(l.x), l.y, round(l.width)))
        .collect()
}

#[test]
fn a_raw_title_in_a_cell_is_measured_without_an_indent() {
    let rows = lines(
        "<table><tr><td><p>第一章</p></td><td>x</td></tr></table>",
        200.,
    );
    assert_eq!(rows[0], (0, 0, 9, 0., 0., 36.));
    assert_eq!(rows[1].3, 36.);
}

#[test]
fn a_float_behind_a_raw_title_starts_below_it() {
    let rows = lines("<p>第一章<b style='float:left'>x</b></p>", 200.);
    let expected = [(0, 0, 9, 0., 0., 36.), (0, 9, 10, 0., 28., 11.83)];
    assert_eq!(rows, expected);
}

#[test]
fn han_text_behind_a_float_indents_its_paragraph() {
    let rows = lines("<p>ab あい<b style='float:right'>x</b>中</p>", 200.);
    let expected = [(0, 9, 10, 188.17, 0., 11.83), (0, 0, 13, 40., 0., 64.)];
    assert_eq!(rows, expected);
}

#[test]
fn a_word_broken_around_hidden_text_does_not_show_it() {
    let shown = lines("<p>fltrailertrailer</p>", 60.);
    let hidden = lines("<p>fltrai<b style='display:none'>o</b>lertrailer</p>", 60.);
    let widths = |rows: &[(usize, usize, usize, f32, f32, f32)]| -> Vec<f32> {
        rows.iter().map(|row| row.5).collect()
    };
    assert!(shown.len() > 1);
    assert_eq!(widths(&shown), widths(&hidden));
}

#[test]
fn a_leading_break_does_not_hide_han_text_from_the_indent() {
    let rows = lines("<p><br/>中ab</p>", 200.);
    assert_eq!(rows, [(0, 0, 5, 40., 0., 35.)]);
    let rows = lines("<p><b> </b><br/>中</p>", 200.);
    assert_eq!(rows, [(0, 0, 3, 40., 0., 12.)]);
}
