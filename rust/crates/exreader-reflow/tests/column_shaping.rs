// SPDX-License-Identifier: MIT
//! Vertical flow: rotated runs keep their horizontal shape, upright glyphs
//! use painted bearings, and decorations follow the block axis. Expected
//! values come from the reference engine.
use exreader_core::error::Format;
use exreader_reflow::text::{GLYPH_SIDEWAYS, GLYPH_VERTICAL, ShapeOptions};
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions};
use std::{path::Path, sync::Arc};

fn font(path: &str) -> Arc<FontSet> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    Arc::new(FontSet::open(root.join(path)).unwrap())
}

fn layout(font: &Arc<FontSet>, body: &str, css: &str) -> Layout {
    let html = format!("<html><body>{body}</body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 200.,
            height: 300.,
            margin: 20.,
            font_size: 16.,
            line_height: 1.25,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!(
            "html{{writing-mode:vertical-lr}}p{{margin:0}}{css}"
        )),
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap()
}

#[test]
fn rotated_runs_keep_ligatures_and_the_line_baseline() {
    let noto = font("bindings/assets/NotoSans-Regular.ttf");
    let page = layout(&noto, "<p>fi office</p>", "p{font-size:22px}");
    let glyphs = page.glyphs();
    assert_eq!(
        (glyphs[0].glyph, glyphs[0].start, glyphs[0].end),
        (1652, 0, 2)
    );
    for g in glyphs {
        assert_eq!(
            g.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS),
            GLYPH_VERTICAL | GLYPH_SIDEWAYS
        );
        assert_eq!(g.x.to_bits(), glyphs[0].x.to_bits());
    }
}

#[test]
fn punctuation_uses_only_substitutions_for_the_default_script() {
    // Native layout shapes these Tr characters as independent clusters.
    // The hani fixture also maps U+FE3D directly in cmap.
    for (kind, text, expected, sideways) in [
        ("plain", "〈", 5, true),
        ("hani", "《", 5, true),
        ("vert", "〈", 8, false),
        ("vrt2", "〈", 10, false),
    ] {
        let face = font(&format!("tests/fixtures/fonts/vertical-{kind}.ttf"));
        let page = layout(&face, &format!("<p>{text}</p>"), "");
        let glyphs = page.glyphs();
        assert_eq!(glyphs.len(), 1, "{kind}");
        let g = &glyphs[0];
        assert_eq!(g.glyph, expected, "{kind}");
        assert_eq!(g.codepoint, text.chars().next().unwrap() as u32, "{kind}");
        assert_eq!((g.start, g.end), (0, text.len()), "{kind}");
        assert_ne!(g.flags & GLYPH_VERTICAL, 0, "{kind}");
        assert_eq!(g.flags & GLYPH_SIDEWAYS != 0, sideways, "{kind}");
    }
}

#[test]
fn punctuation_tracks_the_script_of_its_vertical_run() {
    let face = font("tests/fixtures/fonts/vertical-hani.ttf");
    for (text, ids) in [
        ("，", &[6][..]),
        ("。", &[6][..]),
        ("甲，", &[4, 9][..]),
        ("，甲", &[9, 4][..]),
    ] {
        let page = layout(&face, &format!("<p>{text}</p>"), "");
        assert_eq!(
            page.glyphs().iter().map(|g| g.glyph).collect::<Vec<_>>(),
            ids,
            "{text}"
        );
    }
}

#[test]
fn an_orientation_change_that_turns_nothing_keeps_the_run_together() {
    let face = font("tests/fixtures/fonts/vertical-hani.ttf");
    for (body, ids) in [
        (
            "，<span style=\"text-orientation:upright\">甲</span>",
            [9, 4],
        ),
        (
            "甲<span style=\"text-orientation:upright\">，</span>",
            [4, 9],
        ),
        // A turned glyph ends the run and leaves the comma without a script.
        (
            "，<span style=\"text-orientation:sideways\">甲</span>",
            [6, 4],
        ),
    ] {
        let page = layout(&face, &format!("<p>{body}</p>"), "");
        assert_eq!(
            page.glyphs().iter().map(|g| g.glyph).collect::<Vec<_>>(),
            ids,
            "{body}"
        );
    }
}

#[test]
fn neutral_pairs_use_the_default_scripts_kerning() {
    use exreader_reflow::text::ShapeFeature;
    // The fixture has GPOS kern for latn and a different classic kern pair.
    let face = font("tests/fixtures/fonts/vertical-hani.ttf");
    for (text, advances) in [
        ("19", &[7., 12.][..]),
        ("A19", &[12., 10., 12.][..]),
        ("AV", &[10., 12.][..]),
    ] {
        for mode in ["horizontal-tb", "vertical-lr", "vertical-rl"] {
            let page = layout(
                &face,
                &format!("<p>{text}</p>"),
                &format!("html{{writing-mode:{mode}}}p{{font-size:20px}}"),
            );
            assert_eq!(
                page.glyphs().iter().map(|g| g.advance).collect::<Vec<_>>(),
                advances,
                "{text} {mode}"
            );
        }
    }
    let off = [ShapeFeature {
        tag: u32::from_be_bytes(*b"kern"),
        value: 0,
    }];
    for (script, first) in [(0, 7.), (u32::from_be_bytes(*b"latn"), 10.)] {
        let mut opts = ShapeOptions::new(20.);
        opts.script = script;
        assert_eq!(
            face.shape_sdk(0, "19", &opts, false).unwrap()[0].advance_x,
            first
        );
        opts.features = &off;
        assert_eq!(
            face.shape_sdk(0, "19", &opts, false).unwrap()[0].advance_x,
            12.
        );
    }
}

#[test]
fn punctuation_compression_uses_the_painted_vertical_extent() {
    let face = font("tests/fixtures/fonts/cjk-punctuation.ttf");
    for mode in ["vertical-lr", "vertical-rl"] {
        for (size, first) in [(16., 16.), (17.5, 17.), (20., 18.), (24., 22.)] {
            let css = format!("html{{writing-mode:{mode}}}p{{font-size:{size}px}}");
            let page = layout(&face, "<p>。。</p>", &css);
            assert_eq!(
                page.glyphs().iter().map(|g| g.advance).collect::<Vec<_>>(),
                [first, size],
                "{mode} {size}"
            );
        }
    }
}

#[test]
fn vertical_offsets_contain_positioning_only() {
    let font = font("tests/fixtures/fonts/vertical-vert.ttf");
    for size in [13.5, 16., 24.] {
        let options = ShapeOptions::new(size);
        for glyph in font.shape_vertical(0, "AVA", &options).unwrap() {
            assert_eq!((glyph.offset_x, glyph.offset_y), (0., 0.));
            assert_eq!(glyph.advance_y.to_bits(), (-size.round()).to_bits());
        }
    }
}

#[test]
fn a_uniform_frame_closes_on_every_page_of_a_column_flow() {
    let fallback = font("tests/fixtures/fonts/fallback.ttf");
    let body = "<p>We. over end, 345 We. jumps 345 office To lazy over the dog q fox \
                quick AVATAR dog dog the We. office</p>";
    let page = layout(&fallback, body, "p{border:1px solid #345}");
    let boxes = page
        .boxes()
        .iter()
        .map(|b| (b.page, b.x, b.y, b.width, b.height, b.border_width, b.flags))
        .collect::<Vec<_>>();
    assert_eq!(
        boxes,
        [
            (0, 20., 20., 160., 260., 1., 0),
            (1, 20., 20., 55., 260., 1., 0)
        ]
    );
}
