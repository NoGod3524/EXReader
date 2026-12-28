// SPDX-License-Identifier: MIT

//! Vertical typography, ruby hit regions and mixed writing-mode replay.

use exreader_core::document::Document;
use exreader_core::error::Format;
use exreader_reflow::{
    BOUNDARY_LINE, FontInput, FontSet, GLYPH_COMBINED, GLYPH_VERTICAL, Layout, LayoutConfig,
    LayoutOptions, Pager,
};
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::Arc;
use zip::{ZipWriter, write::SimpleFileOptions};

fn compose(body: &str, css: &str, w: f32, h: f32) -> (Layout, Pager) {
    let font = Arc::new(
        FontSet::open(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/fonts/vertical-vrt2.ttf"),
        )
        .expect("vertical fixture"),
    );
    let doc = Arc::new(
        exreader_formats::open_memory(
            Format::Html,
            format!("<html><body>{body}</body></html>").as_bytes(),
        )
        .expect("HTML"),
    );
    let config = LayoutConfig {
        page: LayoutOptions {
            width: w,
            height: h,
            margin: 10.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(css.to_owned()),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).expect("layout");
    let pager = Pager::create(doc, Some(font), &config).expect("pager");
    (layout, pager)
}

fn assert_hits(layout: &Layout) {
    for line in layout.lines() {
        for g in &layout.glyphs()[line.glyph_start..line.glyph_start + line.glyph_count] {
            let (x, y) = if g.flags & GLYPH_VERTICAL == 0 {
                (g.x + g.advance * 0.25, line.y + line.height * 0.5)
            } else {
                (line.x + line.width * 0.5, g.baseline + g.advance * 0.25)
            };
            assert_eq!(layout.hit_test(line.page, x, y), Some(g.cluster_start));
        }
    }
}

#[test]
fn text_across_a_float_indents_a_line_unless_a_break_separates_it() {
    for (body, x) in [
        ("<p>A<br/><span></span>甲</p>", 10.),
        ("<p>A<span></span>甲</p>", 50.),
        ("<p>甲<span></span>A</p>", 50.),
    ] {
        let css = "p{margin:0}span{float:right;width:20px}";
        let (layout, _) = compose(body, css, 200., 200.);
        assert!((layout.lines()[0].x - x).abs() < 0.01, "{body}");
    }
}

#[test]
fn a_float_takes_its_share_of_the_page_in_a_padded_cell() {
    let css = "html{writing-mode:vertical-rl}td{padding:10px}span{float:right;width:25%}";
    let body = "<table><tr><td><span></span></td></tr><tr><td>甲</td></tr></table>";
    let (layout, _) = compose(body, css, 200., 120.);
    // A quarter of 180 pixels between two paddings.
    assert!((layout.boxes()[0].width - 65.).abs() < 0.01);
}

/// The font has vertical forms for Han text only. They move the ink of a comma
/// from the end of its cell to the start. Pairs are not kerned.
fn han_commas(bearings: [i16; 2]) -> FontSet {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/fonts/vertical-hani.ttf");
    let mut data = std::fs::read(path).unwrap();
    let count = usize::from(u16::from_be_bytes([data[4], data[5]]));
    let entry = |data: &[u8], tag: &[u8]| {
        let mut entries = (0..count).map(|i| 12 + 16 * i);
        entries.find(|&at| data[at..at + 4] == *tag).unwrap()
    };
    let kerning = entry(&data, b"GPOS");
    data[kerning + 3] = b'X';
    let table = entry(&data, b"vmtx") + 8;
    let table = u32::from_be_bytes(data[table..table + 4].try_into().unwrap()) as usize;
    // One advance precedes the bearings.
    for (glyph, bearing) in [(6, bearings[0]), (9, bearings[1])] {
        let at = table + 2 + 2 * glyph;
        data[at..at + 2].copy_from_slice(&bearing.to_be_bytes());
    }
    FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap()
}

/// Source range and length of every column of one paragraph.
fn columns(font: &Arc<FontSet>, text: &str, height: f32) -> Vec<(usize, usize, f32)> {
    let html = format!("<html><body><p>{text}</p></body></html>");
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
    let css = "*{writing-mode:vertical-rl;margin:0;text-indent:0}";
    columns_of(font, &doc, height, css)
}

fn columns_of(
    font: &Arc<FontSet>,
    doc: &Arc<Document>,
    height: f32,
    css: &str,
) -> Vec<(usize, usize, f32)> {
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 300.,
            height,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(css.into()),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(doc, Some(Arc::clone(font)), &config, None).unwrap();
    let lines = layout.lines().iter();
    lines.map(|l| (l.start, l.end, l.height)).collect()
}

/// A book of one chapter. The HTML reader does not keep tables like this one.
fn epub(body: &str) -> Arc<Document> {
    let page = format!(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>t</title></head>\
         <body>{body}</body></html>"
    );
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "a.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        ("a.xhtml", page.as_str()),
    ] {
        book.start_file(name, SimpleFileOptions::default()).unwrap();
        book.write_all(text.as_bytes()).unwrap();
    }
    let data = book.finish().unwrap().into_inner();
    Arc::new(exreader_formats::open_memory(Format::Epub, &data).unwrap())
}

#[test]
fn a_narrow_column_counts_marks_as_they_are_alone() {
    // The second cell takes the rest of the height, so the first one shows
    // how narrow its marks were measured.
    let font = Arc::new(han_commas([900, 0]));
    let text = format!(
        "<table style=\"height:45px\"><tr>\
         <td>A<span style=\"text-orientation:upright\">甲〈、、</span></td>\
         <td>{}</td></tr></table>",
        "甲".repeat(20)
    );
    let css = "html{writing-mode:vertical-rl}";
    let lines = columns_of(&font, &epub(&text), 200., css);
    let first = lines.iter().take(2).map(|&(start, end, h)| (start, end, h));
    assert_eq!(
        first.collect::<Vec<_>>(),
        [(0, 4, 32.), (4, 13, 56.)],
        "{lines:?}"
    );
}

#[test]
fn an_upright_span_keeps_its_marks_together_behind_a_mixed_letter() {
    let font = Arc::new(han_commas([900, 0]));
    let text = "<div style=\"height:75px\">A<span style=\"text-orientation:upright\">\
                〈、，甲</span></div>";
    let lines = columns(&font, text, 200.);
    assert_eq!(lines, [(0, 10, 70.), (10, 13, 20.)]);
}

#[test]
fn a_mark_gives_up_space_for_a_line_as_it_is_shaped_between_breaks() {
    let font = Arc::new(han_commas([900, 0]));
    for (text, height, expected) in [
        // The comma shares its segment with an ideograph.
        ("甲、甲甲甲甲", 76., [(0, 12), (12, 18)]),
        // The bracket is rotated, and the comma alone has no vertical form.
        ("甲甲〈、甲甲甲", 86., [(0, 12), (12, 21)]),
        ("甲甲〈、甲甲甲", 90., [(0, 15), (15, 21)]),
    ] {
        let lines: Vec<_> = columns(&font, text, height)
            .iter()
            .map(|&(start, end, _)| (start, end))
            .collect();
        assert_eq!(lines, expected, "{text} {height}");
    }
}

#[test]
fn a_column_is_broken_earlier_if_its_shown_marks_keep_their_space() {
    // A comma alone could give up space for the line, but the one shown cannot.
    let font = Arc::new(han_commas([0, 900]));
    // A forced break behind the text does not excuse its length.
    for text in ["甲《，甲甲甲", "甲《，甲甲甲<br/>"] {
        for height in [106., 109.] {
            for (_, _, length) in columns(&font, text, height) {
                assert!(length <= height + 0.01, "{length} in {height} {text}");
            }
        }
    }
}

#[test]
fn a_bracket_holds_small_kana_across_a_space_behind_a_float() {
    let css = "p{margin:0;text-indent:0}span{float:right;width:100%}";
    let (layout, _) = compose("<p>」<span>甲</span> ャ</p>", css, 120., 200.);
    let kana = layout.glyphs().iter().find(|g| g.codepoint == 0x30e3);
    let boundaries = kana.expect("kana").boundaries;
    assert_eq!(boundaries & u32::from(BOUNDARY_LINE), 0, "{boundaries}");
}

#[test]
fn a_space_allows_a_break_in_front_of_small_kana() {
    // Only sentence marks and brackets hold on across a space.
    for (body, expected) in [
        ("<p>甲甲甲 ャ甲</p>", [(0, 10), (10, 16)]),
        ("<p>甲甲甲 ー甲</p>", [(0, 10), (10, 16)]),
        ("<p>甲甲甲 。甲</p>", [(0, 6), (6, 16)]),
    ] {
        let (layout, _) = compose(body, "p{margin:0;text-indent:0}", 74., 200.);
        let lines: Vec<_> = layout.lines().iter().map(|l| (l.start, l.end)).collect();
        assert_eq!(lines, expected, "{body}");
    }
}

#[test]
fn a_line_aligned_to_the_left_end_of_rtl_text_fills_its_width() {
    for (css, width) in [("end", 86.), ("left", 86.), ("right", 84.), ("start", 84.)] {
        let css = format!("p{{margin:0;text-indent:0;direction:rtl;text-align:{css}}}");
        let (layout, _) = compose("<p>甲甲甲甲甲甲甲甲</p>", &css, 106., 200.);
        assert!((layout.lines()[0].width - width).abs() < 0.01, "{css}");
    }
}

#[test]
fn combined_digits_stay_on_one_column_and_share_a_cell() {
    let (layout, _) = compose(
        "<p>甲甲甲甲甲12甲</p>",
        "html,body,p{writing-mode:vertical-rl;text-indent:0;text-combine-upright:digits}",
        100.,
        130.,
    );
    let g = layout.glyphs();
    assert_eq!(g.len(), 8);
    assert_eq!(
        g.iter().filter(|it| it.flags & GLYPH_COMBINED != 0).count(),
        2
    );
    assert!(g[5].x < g[4].x);
    assert_eq!((g[5].x, g[5].baseline), (g[6].x, g[6].baseline));
    assert_eq!((g[5].advance, g[6].advance), (0., 20.));
    assert!((g[5].offset_x + 10.).abs() < 0.01);
    assert!((g[5].size - 20. * 20. / 24.).abs() < 0.01);
    assert_hits(&layout);
}

#[test]
fn ruby_rows_are_individually_selectable() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let (layout, _) = compose(
            "<p>A<ruby>甲<rp>(</rp><rt>AA</rt><rp>)</rp></ruby>A</p>",
            &format!("html,body,p{{writing-mode:{mode}}} ruby{{ruby-position:under}}"),
            100.,
            140.,
        );
        assert_eq!(layout.glyphs().len(), 5);
        assert_eq!(
            layout
                .glyphs()
                .iter()
                .filter(|g| (g.size - 10.).abs() < 0.01)
                .count(),
            2
        );
        assert_hits(&layout);
    }
}

#[test]
fn local_writing_mode_survives_page_eviction() {
    let modes = ["horizontal-tb", "vertical-rl", "vertical-lr"];
    for outer in modes {
        for inner in modes {
            if inner == outer {
                continue;
            }
            let dimension = if inner == "horizontal-tb" {
                "width"
            } else {
                "height"
            };
            let (layout, mut pager) = compose(
                &format!(
                    "<p>A甲</p><div><p>{}</p></div><p>甲A</p>",
                    "甲A".repeat(240)
                ),
                &format!(
                    "html,body{{writing-mode:{outer}}} div{{writing-mode:{inner};{dimension}:80px}}"
                ),
                160.,
                180.,
            );
            assert_eq!(layout.glyphs().len(), 484);
            assert!(layout.pages().len() > 3);
            assert_hits(&layout);
            pager.set_cache(1, 128 * 1024).expect("cache");
            pager
                .set_checkpoints(8, 512 * 1024, 1)
                .expect("checkpoints");
            let last = layout.pages().len() - 1;
            for k in [last, 1, last - 1, 0, last / 2] {
                let page = pager.get(k, None).expect("replay");
                let full = layout.pages()[k];
                let part = page.pages()[0];
                assert_eq!(
                    (part.start, part.end, part.line_count),
                    (full.start, full.end, full.line_count)
                );
                let expected = layout
                    .glyphs()
                    .iter()
                    .filter(|g| g.page == k)
                    .map(|g| (g.start, g.end, g.x, g.baseline, g.flags));
                assert!(
                    expected.eq(page
                        .glyphs()
                        .iter()
                        .map(|g| (g.start, g.end, g.x, g.baseline, g.flags)))
                );
            }
            assert!(pager.stats().restored_checkpoints > 0);
        }
    }
}

#[test]
fn split_orthogonal_background_uses_page_local_source_ranges() {
    let (layout, mut pager) = compose(
        &format!("<p>A</p><div><p>{}</p></div><p>A</p>", "甲".repeat(128)),
        "body{writing-mode:horizontal-tb}div{writing-mode:vertical-rl;height:120px;padding:2px;border:1px solid black;background:#eef}",
        160.,
        180.,
    );
    assert!(layout.pages().len() > 3);
    pager.set_cache(1, 128 * 1024).expect("cache");
    pager
        .set_checkpoints(8, 1024 * 1024, 1)
        .expect("checkpoints");
    for (index, page) in layout.pages().iter().enumerate().rev() {
        let part = pager.get(index, None).expect("replay");
        let mut expected = layout.boxes()[page.box_start..page.box_start + page.box_count].to_vec();
        for b in &mut expected {
            b.page = 0;
        }
        assert_eq!(part.boxes(), expected.as_slice());
    }
}

#[test]
fn excessive_writing_mode_nesting_is_bounded() {
    let body = format!(
        "<html><body><p>A</p>{}A{}</body></html>",
        "<div style='writing-mode:vertical-rl'><div style='writing-mode:horizontal-tb'>".repeat(5),
        "</div>".repeat(10)
    );
    let doc = exreader_formats::open_memory(Format::Html, body.as_bytes()).expect("HTML");
    let result = Layout::create_ex(&doc, None, &LayoutConfig::default(), None);
    let err = result.expect_err("nested contexts must be bounded");
    assert_eq!(err.status, exreader_core::error::Status::Limit);
}

#[test]
fn leading_table_inherits_vertical_viewport() {
    let (layout, _) = compose(
        "<table><tr><td>A</td><td>A</td></tr></table>",
        "html{writing-mode:vertical-rl} table{height:120px;table-layout:fixed} td{text-orientation:upright}",
        200.,
        180.,
    );
    let [a, b] = layout.glyphs() else {
        panic!("expected two cells")
    };
    assert_ne!(a.flags & GLYPH_VERTICAL, 0);
    assert!((a.x - b.x).abs() < 0.01);
    assert!((b.baseline - a.baseline - 60.).abs() < 0.01);
}

#[test]
fn a_wrapped_upright_line_takes_the_forms_of_its_own_text() {
    // This font has vertical forms for Han text only. The digit loses its
    // form once the ideograph behind the space moves to the next column.
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/fonts/vertical-hani.ttf");
    let font = Arc::new(FontSet::open(path).unwrap());
    let digit = |height| {
        let html = "<html><body><p><span>9 甲</span></p></body></html>";
        let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
        let config = LayoutConfig {
            page: LayoutOptions {
                width: 300.,
                height,
                margin: 0.,
                font_size: 20.,
                line_height: 1.2,
                paragraph_spacing: 0.,
            },
            user_css: Some(
                "*{writing-mode:vertical-rl;margin:0;text-indent:0;text-orientation:upright}"
                    .into(),
            ),
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&Arc::new(doc), Some(font.clone()), &config, None).unwrap();
        (layout.lines().len(), layout.glyphs()[0].glyph)
    };
    assert_eq!(digit(200.), (1, 8));
    assert_eq!(digit(45.), (2, 5));
}
