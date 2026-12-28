// SPDX-License-Identifier: MIT
//! Embedded monochrome bitmaps replace outlines at the sizes of a strike.
//! Advances, line metrics and synthetic weight come from the reference engine.
use exreader_core::error::Format;
use exreader_reflow::{
    FontInput, FontSet, Layout, LayoutConfig, LayoutOptions, render::render_page_color,
};
use std::{path::Path, sync::Arc};

/// Add one 14-pixel strike for two glyphs, located by a sparse index.
fn strike_font() -> Arc<FontSet> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts/primary.ttf");
    let source = std::fs::read(path).unwrap();
    let mut tables: Vec<([u8; 4], Vec<u8>)> = source[12..]
        .as_chunks::<16>()
        .0
        .iter()
        .take(usize::from(u16::from_be_bytes([source[4], source[5]])))
        .map(|entry| {
            let word =
                |at: usize| u32::from_be_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
            let tag = entry[..4].try_into().unwrap();
            (tag, source[word(8)..word(8) + word(12)].to_vec())
        })
        .collect();
    let image = |advance| [3, 4, 1, 5, advance, 0b1010_0000, 0b0101_0000, 0b1111_0000];
    let mut data = 0x0002_0000_u32.to_be_bytes().to_vec();
    data.extend(image(9));
    data.extend(image(8));
    let mut list = Vec::new();
    for half in [2_u16, 3] {
        list.extend(half.to_be_bytes());
    }
    list.extend(8_u32.to_be_bytes());
    list.extend([0, 4, 0, 1, 0, 0, 0, 4, 0, 0, 0, 2]);
    for half in [2_u16, 0, 3, 8, 0, 16] {
        list.extend(half.to_be_bytes());
    }
    let mut index = 0x0002_0000_u32.to_be_bytes().to_vec();
    for word in [1, 56, list.len() as u32, 1, 0] {
        index.extend(word.to_be_bytes());
    }
    for _ in 0..2 {
        index.extend([12, 254, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
    index.extend([0, 2, 0, 3, 14, 14, 1, 1]);
    index.extend(list);
    tables.push((*b"EBDT", data));
    tables.push((*b"EBLC", index));
    tables.sort_by_key(|t| t.0);
    let mut font = 0x0001_0000_u32.to_be_bytes().to_vec();
    font.extend((tables.len() as u16).to_be_bytes());
    font.extend([0; 6]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        font.extend(tag);
        for word in [0, offset as u32, data.len() as u32] {
            font.extend(word.to_be_bytes());
        }
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in tables {
        font.extend(&data);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    Arc::new(FontSet::create(&[FontInput::from_vec(font, 0)]).unwrap())
}

fn layout(font: &Arc<FontSet>, body: &str, size: f32) -> Layout {
    let html = format!("<html><body><p>{body}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 60.,
            height: 40.,
            margin: 4.,
            font_size: 14.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!("p{{margin:0;font-size:{size}px}}")),
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap()
}

/// Dark pixels of the first page as (x, y) pairs.
fn ink(layout: &Layout) -> Vec<(usize, usize)> {
    let page = render_page_color(layout, None, 0).unwrap();
    let stride = page.stride as usize;
    page.pixels
        .chunks(stride)
        .enumerate()
        .flat_map(|(y, row)| {
            row.as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter(|(_, p)| p[0] < 255)
                .map(move |(x, _)| (x, y))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn a_strike_sets_advances_and_the_line_baseline() {
    let font = strike_font();
    for (size, advances, baseline) in [
        (14., [9., 7.], 16.9),
        (13.6, [9., 7.], 16.66),
        (15., [8., 8.], 17.5),
    ] {
        let layout = layout(&font, "AB", size);
        let glyphs = layout.glyphs();
        assert_eq!([glyphs[0].advance, glyphs[1].advance], advances, "{size}");
        assert!((glyphs[0].baseline - baseline).abs() < 0.001, "{size}");
    }
}

#[test]
fn combined_ink_next_to_a_strike_is_measured_at_its_size() {
    let font = strike_font();
    let html = "<html><body><p><span style=\"text-combine-upright:all\">A</span></p></body></html>";
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        user_css: Some("*{writing-mode:vertical-rl;margin:0;font-size:13.6px}".into()),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&doc, Some(font), &config, None).unwrap();
    // The box of "A" spans -90 to 627 of 64ths at 14px, not at 13.6px.
    let expected = -(13.6 + 537. / 64.) / 2.;
    let offset = layout.glyphs()[0].offset_y;
    assert!((offset - expected).abs() < 0.001, "{offset}");
}

#[test]
fn bitmaps_are_painted_and_emboldened_by_whole_pixels() {
    let font = strike_font();
    let regular = layout(&font, "A", 14.);
    let mut expected = vec![(5, 12), (7, 12), (6, 13), (8, 13)];
    expected.extend((5..9).map(|x| (x, 14)));
    assert_eq!(ink(&regular), expected);
    let bold = layout(&font, "<b>A</b>", 14.);
    assert_eq!(bold.glyphs()[0].advance.to_bits(), 10_f32.to_bits());
    let mut expected: Vec<_> = (5..9).map(|x| (x, 12)).collect();
    expected.extend((6..10).map(|x| (x, 13)));
    expected.extend((5..10).map(|x| (x, 14)));
    assert_eq!(ink(&bold), expected);
}
