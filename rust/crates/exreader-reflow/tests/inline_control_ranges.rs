// SPDX-License-Identifier: MIT
//! Source byte ranges of controls in styled EPUB text, checked against the native layout.
use exreader_core::document::{Document, Resource};
use exreader_core::error::Format;
use exreader_reflow::{
    FontInput, FontSet, GLYPH_HIDDEN, GLYPH_VERTICAL, Layout, LayoutConfig, LayoutOptions,
};
use std::{path::Path, sync::Arc};

fn layout(body: &str, css: &str, fonts: &[&str]) -> Layout {
    let mut doc = Document::new_empty(Format::Epub);
    doc.resources.push(Resource {
        id: "part".into(),
        path: "part.xhtml".into(),
        media_type: "application/xhtml+xml".into(),
        properties: String::new(),
        data: None,
    });
    let xml =
        format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>{body}</p></body></html>"#);
    exreader_formats::xml::parse_xml_chapter(&mut doc, xml.as_bytes(), 0, true, true, "html", None)
        .unwrap();
    doc.finish_projection().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts");
    let inputs = fonts
        .iter()
        .map(|name| FontInput::from_vec(std::fs::read(root.join(name)).unwrap(), 0))
        .collect::<Vec<_>>();
    let font = Arc::new(FontSet::create(&inputs).unwrap());
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 240.,
            height: 240.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some(format!("p{{margin:0;text-indent:0}}{css}")),
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(font), &config, None).unwrap()
}

#[test]
fn cmap_variations_keep_unconsumed_controls_in_the_shaped_range() {
    // This face has cmap format 14 without GSUB or GPOS.
    for (text, id) in [
        ("A\u{fe0d}", 2),
        ("A\u{fe0f}\u{fe0f}", 3),
        ("A\u{200d}", 2),
        ("甲\u{e0101}\u{200c}", 3),
    ] {
        let page = layout(text, "", &["uvs.ttf"]);
        let glyphs = page.glyphs();
        assert_eq!(glyphs.len(), 2, "{text:?}");
        assert_eq!([glyphs[0].glyph, glyphs[1].glyph], [id, 0]);
        for g in glyphs {
            assert_eq!((g.start, g.end), (0, text.len()));
            assert_eq!((g.cluster_start, g.cluster_end), (0, text.len()));
            assert_eq!(g.codepoint, text.chars().next().unwrap() as u32);
        }
        assert_ne!(glyphs[1].flags & GLYPH_HIDDEN, 0);
        assert_eq!((glyphs[1].advance, glyphs[1].boundaries), (0., 0));
    }
}

#[test]
fn inline_controls_follow_the_base_but_a_differently_sized_mark_keeps_its_own_range() {
    let page = layout(
        "A<span style='font-size:24px'>\u{fe0f}</span><i>\u{200d}</i>",
        "",
        &["fallback.ttf", "uvs.ttf"],
    );
    let glyphs = page.glyphs();
    assert_eq!(glyphs.len(), 2);
    assert_eq!([glyphs[0].glyph, glyphs[1].glyph], [3, 0]);
    for g in glyphs {
        assert_eq!((g.start, g.end, g.font_index, g.size), (0, 7, 1, 20.));
    }
    assert_ne!(glyphs[1].flags & GLYPH_HIDDEN, 0);

    let page = layout(
        "A<span style='font-size:24px'>\u{fe0f}\u{301}</span>",
        "",
        &["uvs.ttf"],
    );
    let glyphs = page.glyphs();
    assert_eq!(glyphs.len(), 2);
    assert_eq!((glyphs[0].glyph, glyphs[0].start, glyphs[0].end), (3, 0, 4));
    assert_eq!((glyphs[1].glyph, glyphs[1].start, glyphs[1].end), (5, 4, 6));
    assert_eq!(glyphs[1].size, 24.);
    for g in glyphs {
        assert_eq!((g.cluster_start, g.cluster_end), (0, 6));
    }
}

#[test]
fn a_change_of_style_inside_a_later_cluster_keeps_the_selector_separate() {
    let page = layout(
        "AA<span style='font-size:24px'>\u{fe0f}</span>",
        "",
        &["uvs.ttf"],
    );
    let glyphs = page.glyphs();
    assert_eq!(glyphs.len(), 3);
    assert_eq!((glyphs[1].glyph, glyphs[1].start, glyphs[1].end), (2, 1, 2));
    assert_eq!((glyphs[2].glyph, glyphs[2].start, glyphs[2].end), (0, 2, 5));
    assert_ne!(glyphs[2].flags & GLYPH_HIDDEN, 0);
    for g in &glyphs[1..] {
        assert_eq!((g.cluster_start, g.cluster_end), (1, 5));
    }
}

#[test]
fn reshaping_preserves_source_gaps_and_applies_host_spacing_once() {
    let page = layout(
        "A<span style='display:none'>hide</span><span style='font-size:24px'>\u{fe0f}</span>",
        "*{letter-spacing:2px}",
        &["uvs.ttf"],
    );
    assert_eq!(page.glyphs().len(), 1);
    let glyph = page.glyphs()[0];
    assert_eq!((glyph.glyph, glyph.start, glyph.end), (3, 0, 8));
    assert_eq!((glyph.cluster_start, glyph.cluster_end), (0, 8));
    assert_eq!(glyph.advance, 16.);
}

#[test]
fn vertical_controls_use_the_nominal_glyph_after_column_positioning() {
    let page = layout(
        "甲A甲甲\u{fe00}",
        "html{writing-mode:vertical-rl}",
        &["uvs.ttf"],
    );
    let glyphs = page.glyphs();
    let cluster = &glyphs[glyphs.len() - 2..];
    assert_eq!([cluster[0].glyph, cluster[1].glyph], [3, 0]);
    for g in cluster {
        assert_eq!(
            (g.start, g.end, g.cluster_start, g.cluster_end),
            (7, 13, 7, 13)
        );
        assert_ne!(g.flags & GLYPH_VERTICAL, 0);
    }
    assert_ne!(cluster[1].flags & GLYPH_HIDDEN, 0);
    assert_eq!(cluster[1].advance, 0.);
}
