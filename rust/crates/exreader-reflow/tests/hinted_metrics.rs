// SPDX-License-Identifier: MIT

//! Metrics of glyphs as a page paints them. The expected values are those of
//! the C library with the same fonts.

use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, LayoutOptions};
use std::path::PathBuf;
use std::sync::Arc;

fn read(name: &str) -> Vec<u8> {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    std::fs::read(fixtures.join(name)).unwrap()
}

fn layout(font: Vec<u8>, text: &str, size: f32, vertical: bool) -> Layout {
    let font = FontSet::create(&[FontInput::from_vec(font, 0)]).unwrap();
    let mode = if vertical {
        "vertical-rl"
    } else {
        "horizontal-tb"
    };
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 300.,
            height: 400.,
            margin: 8.,
            font_size: size,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!(
            "html,body,p{{writing-mode:{mode};margin:0;text-indent:0}}"
        )),
        ..LayoutConfig::default()
    };
    let html = format!("<html><body><p>{text}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    Layout::create_ex(&doc, Some(Arc::new(font)), &config, None).unwrap()
}

fn place(data: &[u8], tag: [u8; 4]) -> usize {
    let count = usize::from(u16::from_be_bytes([data[4], data[5]]));
    let mut entries = (0..count).map(|i| 12 + 16 * i);
    entries.find(|&at| data[at..at + 4] == tag).unwrap()
}

fn start(data: &[u8], tag: [u8; 4]) -> usize {
    let at = place(data, tag) + 8;
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize
}

/// The vertical test font with a control program.
fn programmed(program: [u8; 4]) -> Vec<u8> {
    let mut data = read("fonts/vertical-plain.ttf");
    let entry = place(&data, *b"post");
    let prep = start(&data, *b"post");
    let next = start(&data, *b"vhea");
    data[entry..entry + 4].copy_from_slice(b"prep");
    data[prep..next].fill(0);
    data[prep..prep + 4].copy_from_slice(&program);
    data
}

#[test]
fn native_cleartype_rounds_the_origins_of_a_column() {
    // Push 4 and 3, then execute INSTCTRL.
    for (program, size, offset) in [
        ([0xb1, 4, 3, 0x8e], 15., [-4., -12.]),
        ([0; 4], 15., [-5., -12.]),
        ([0xb1, 4, 3, 0x8e], 19., [-5., -15.]),
        ([0; 4], 19., [-6., -15.]),
    ] {
        let page = layout(programmed(program), "甲", size, true);
        let glyph = page.glyphs()[0];
        assert_eq!(
            [glyph.offset_x, glyph.offset_y],
            offset,
            "{program:?} {size}"
        );
    }
}

#[test]
fn a_composite_glyph_can_take_the_metrics_of_a_component() {
    for (flags, expected) in [(0x0202_u16, [13., 13.]), (2, [10., 13.])] {
        let mut data = programmed([0; 4]);
        let cjk = start(&data, *b"hmtx") + 4 * 4;
        data[cjk..cjk + 2].copy_from_slice(&800_u16.to_be_bytes());
        // The letter A consists of the ideograph.
        let letter = start(&data, *b"glyf") + 26;
        data[letter..letter + 2].fill(0xff);
        data[letter + 10..letter + 12].copy_from_slice(&flags.to_be_bytes());
        data[letter + 12..letter + 16].copy_from_slice(&[0, 4, 0, 0]);
        let page = layout(data, "A甲", 16., false);
        let widths: Vec<_> = page.glyphs().iter().map(|g| g.advance).collect();
        assert_eq!(widths, expected, "{flags:#x}");
    }
}

#[test]
fn a_composite_glyph_can_take_the_column_origin_of_a_component() {
    for (flags, offset) in [(0x0202_u16, [-5., -11.]), (2, [-5., -13.])] {
        let mut data = programmed([0; 4]);
        // The ideograph consists of the lower letter A.
        let ideograph = start(&data, *b"glyf") + 76;
        data[ideograph..ideograph + 2].fill(0xff);
        data[ideograph + 10..ideograph + 12].copy_from_slice(&flags.to_be_bytes());
        data[ideograph + 12..ideograph + 16].copy_from_slice(&[0, 2, 0, 0]);
        let glyph = layout(data, "甲", 16., true).glyphs()[0];
        assert_eq!([glyph.offset_x, glyph.offset_y], offset, "{flags:#x}");
    }
}

#[test]
fn small_letters_stretch_the_column_origins_of_their_script() {
    let noto = read("../../bindings/assets/NotoSans-Regular.ttf");
    for (size, offsets) in [
        (12., [-13., -10., -12.]),
        (15., [-15., -12., -15.]),
        (18., [-19., -15., -18.]),
    ] {
        let text = "<span style='text-orientation:upright'>bgЖ</span>";
        let page = layout(noto.clone(), text, size, true);
        let found: Vec<_> = page.glyphs().iter().map(|g| g.offset_y).collect();
        assert_eq!(found, offsets, "{size}");
    }
}

#[test]
fn outlines_measure_color_fonts_and_ligatures_are_not_fitted() {
    for (font, text, glyph, advance) in [
        ("fonts/bitmap.ttf", "A", 2, 14.),
        ("shaping/shaping.ttf", "fi", 7, 7.),
    ] {
        let page = layout(read(font), text, 16., false);
        let found = page.glyphs()[0];
        assert_eq!((found.glyph, found.advance), (glyph, advance), "{font}");
    }
}

#[test]
fn glyphs_without_vertical_outlines_are_centered_in_a_column() {
    for (font, offset) in [
        ("fonts/emoji.ttf", [-8., -11.2]),
        ("fonts/pdf-cubic.otf", [-4., -8.]),
    ] {
        let page = layout(read(font), "№", 16., true);
        let glyph = page.glyphs()[0];
        let found = [glyph.offset_x, glyph.offset_y];
        let near = found.iter().zip(offset).all(|(a, b)| (a - b).abs() < 0.01);
        assert!(near, "{font}: {found:?}");
    }
}

#[test]
fn a_font_without_descent_has_no_room_below_its_line() {
    let page = layout(read("fonts/pdf-cubic.otf"), "A", 16., false);
    let (line, glyph) = (page.lines()[0], page.glyphs()[0]);
    assert!((line.height - 19.2).abs() < 0.01, "{}", line.height);
    assert!(
        (glyph.baseline - line.y - 17.6).abs() < 0.01,
        "{}",
        glyph.baseline
    );
}
