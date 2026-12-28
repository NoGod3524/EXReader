// SPDX-License-Identifier: MIT
//! Public computed border colors and their declaration flags.

use exreader_core::text::Direction;
use exreader_reflow::{ComputedStyle, StyleSheet};

const BLACK: u32 = 0x0000_00ff;
const RED: u32 = 0xff00_00ff;
const BLUE: u32 = 0x0000_ffff;

fn check(declarations: &str, specified: [bool; 4], colors: [u32; 4]) {
    let doc = exreader_formats::parse_html(
        b"<body style='color:red; border:1px solid currentColor'><p>Text</p></body>",
    )
    .unwrap();
    let css = format!("p{{{declarations}}}");
    let sheet =
        StyleSheet::compute(&doc, 16., 1.3, 0., Direction::Ltr, true, Some(&css), None).unwrap();
    let paragraph = doc
        .nodes()
        .iter()
        .position(|node| node.html_tag(doc.format()) == "p")
        .unwrap();
    let style = sheet.get(paragraph);
    assert_eq!(style.border_color_set, specified, "{declarations}");
    assert_eq!(
        style.borders.map(|side| side.color),
        colors,
        "{declarations}"
    );
}

#[test]
fn explicit_black_and_omitted_color_have_distinct_flags() {
    let root = ComputedStyle::root(16., 1.3, Direction::Ltr);
    assert_eq!(root.border_color_set, [false; 4]);
    assert_eq!(root.borders.map(|side| side.color), [BLACK; 4]);
    check("border:1px solid", [false; 4], [BLACK; 4]);
    check("border:1px solid black", [true; 4], [BLACK; 4]);
    check("border-color:transparent", [true; 4], [0; 4]);
}

#[test]
fn current_color_uses_the_final_text_color() {
    check("border:1px solid currentColor", [true; 4], [RED; 4]);
    check(
        "color:red; border:1px solid currentColor; color:blue",
        [true; 4],
        [BLUE; 4],
    );
    check(
        "border-color:CurrentColor red; color:blue",
        [true; 4],
        [BLUE, RED, BLUE, RED],
    );
}

#[test]
fn shorthands_reset_only_their_own_sides() {
    check(
        "border-color:currentColor red; border:1px solid; color:blue",
        [false; 4],
        [BLACK; 4],
    );
    check(
        "border:1px solid currentColor; border-top:2px dashed; border-right-color:red; \
         border-bottom:solid black; border-left-width:3px; color:blue",
        [false, true, true, true],
        [BLACK, RED, BLACK, BLUE],
    );
    check(
        "border:1px solid red; border-left-color:currentColor; border-right:2px solid; color:blue",
        [true, false, true, true],
        [RED, BLACK, RED, BLUE],
    );
}

#[test]
fn invalid_colors_leave_the_prior_declaration_intact() {
    check(
        "border:1px solid currentColor; border-color:red invalid; \
         border-top:2px dashed invalid; border-bottom-color:#xyz; color:blue",
        [true; 4],
        [BLUE; 4],
    );
    check(
        "border:1px solid invalid; border-color:currentColor invalid; border-left-color:bogus",
        [false; 4],
        [BLACK; 4],
    );
}
