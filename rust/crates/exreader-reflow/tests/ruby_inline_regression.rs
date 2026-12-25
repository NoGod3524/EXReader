// SPDX-License-Identifier: MIT

//! Regression tests ensuring ruby groups (base and annotation rows) are never
//! dropped or overwritten across soft wraps, hyphenation, or mixed inline/block
//! flow traversal.

use exreader_core::error::Format;
use exreader_reflow::{
    FontSet, GLYPH_GENERATED, HyphenCasePolicy, HyphenPatternInput, Hyphenator, Layout,
    LayoutConfig, LayoutOptions, Pager,
};
use std::{
    io::{Cursor, Write},
    path::Path,
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn primary_font() -> Arc<FontSet> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    Arc::new(FontSet::open(root.join("tests/fixtures/fonts/primary.ttf")).expect("primary font"))
}

fn epub_with_body(body: &str, css: &str) -> Arc<exreader_core::document::Document> {
    let xhtml = format!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Ruby</title><link rel="stylesheet" href="style.css"/></head><body>{body}</body></html>"#
    );
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">ruby-regression</dc:identifier><dc:title>Ruby</dc:title><dc:language>en</dc:language></metadata><manifest><item id="c" href="chapter.xhtml" media-type="application/xhtml+xml"/><item id="s" href="style.css" media-type="text/css"/></manifest><spine><itemref idref="c"/></spine></package>"#,
        ),
        ("chapter.xhtml", xhtml.as_str()),
        ("style.css", css),
    ] {
        book.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .expect("zip entry");
        book.write_all(text.as_bytes()).expect("zip write");
    }
    let data = book.finish().expect("zip finish").into_inner();
    Arc::new(exreader_formats::open_memory(Format::Epub, &data).expect("open epub"))
}

fn en_hyphenator() -> Arc<Hyphenator> {
    Arc::new(
        Hyphenator::from_patterns(
            &[HyphenPatternInput {
                language: "en".into(),
                patterns: "aa1aaaa aaaa1aa".into(),
                left_min: 1,
                right_min: 1,
            }],
            0,
            HyphenCasePolicy::Literal,
        )
        .expect("hyphenator"),
    )
}

fn narrow_config(width: f32, hyphenator: Option<Arc<Hyphenator>>) -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width,
            height: 100.0,
            margin: 10.0,
            font_size: 14.0,
            line_height: 20.0 / 14.0,
            paragraph_spacing: 0.0,
        },
        user_css: Some("html,body,p{margin:0;padding:0;font-size:14px;line-height:20px}".into()),
        hyphenator,
        ..Default::default()
    }
}

fn assert_all_visible_bytes_covered(doc: &exreader_core::document::Document, layout: &Layout) {
    let text = doc.text().as_bytes();
    let mut covered = vec![false; text.len()];
    let pages = layout.pages();
    for g in layout.glyphs() {
        assert!(g.page < pages.len());
        let p = pages[g.page];
        assert!(
            g.start >= p.start && g.end <= p.end,
            "glyph {}..{} outside page {}..{}",
            g.start,
            g.end,
            p.start,
            p.end
        );
        for slot in &mut covered[g.start..g.end] {
            *slot = true;
        }
    }
    for (i, &b) in text.iter().enumerate() {
        if b > 32 && b != 0xc2 && b != 0xad {
            assert!(
                covered[i],
                "visible byte {i} ({:?}) in {:?} not covered by any glyph",
                b as char,
                doc.text()
            );
        }
    }
}

fn assert_pager_matches(
    doc: Arc<exreader_core::document::Document>,
    font: Arc<FontSet>,
    cfg: &LayoutConfig,
    full: &Layout,
) {
    let mut pager = Pager::create(doc, Some(font), cfg).expect("pager");
    for (page_idx, expected) in full.pages().iter().enumerate() {
        let part = pager.next(None).expect("pager step").expect("page");
        assert_eq!(part.pages().len(), 1);
        let actual = part.pages()[0];
        assert_eq!(
            (actual.start, actual.end, actual.line_count),
            (expected.start, expected.end, expected.line_count),
            "page {page_idx} range mismatch"
        );
        let full_glyphs: Vec<_> = full
            .glyphs()
            .iter()
            .filter(|g| g.page == page_idx)
            .map(|g| (g.start, g.end, g.codepoint, g.flags))
            .collect();
        let part_glyphs: Vec<_> = part
            .glyphs()
            .iter()
            .map(|g| (g.start, g.end, g.codepoint, g.flags))
            .collect();
        assert_eq!(part_glyphs, full_glyphs, "page {page_idx} glyphs mismatch");
    }
    assert!(pager.next(None).expect("pager end").is_none());
}

#[test]
fn soft_wrap_before_space_prefixed_ruby_preserves_base_and_note_without_hyphenator() {
    let font = primary_font();
    let doc = epub_with_body(
        "<p>AAAA <ruby>AA<rt>B</rt></ruby> CCCC</p>",
        "html,body,p{margin:0;padding:0;font-size:14px;line-height:20px}",
    );
    let cfg = narrow_config(55.0, None);
    let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).expect("layout");
    assert_all_visible_bytes_covered(&doc, &layout);
    assert!(
        layout.glyphs().iter().any(|g| g.codepoint == 'B' as u32),
        "ruby annotation glyph missing"
    );
    assert_pager_matches(doc, font, &cfg, &layout);
}

#[test]
fn soft_wrap_before_space_prefixed_ruby_preserves_base_and_note_with_hyphenator() {
    let font = primary_font();
    let doc = epub_with_body(
        "<p>AAAAAA <ruby>AA<rt>A</rt></ruby> AAAAAA</p>",
        "html,body,p{margin:0;padding:0;font-size:14px;line-height:20px} body{hyphens:auto}",
    );
    let cfg = narrow_config(55.0, Some(en_hyphenator()));
    let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).expect("layout");
    assert_all_visible_bytes_covered(&doc, &layout);
    let ranges: Vec<(usize, usize)> = layout.glyphs().iter().map(|g| (g.start, g.end)).collect();
    for expected in [(6, 7), (7, 8), (8, 9), (9, 10), (10, 11)] {
        assert!(
            ranges.contains(&expected),
            "missing ruby span {expected:?} in {ranges:?}"
        );
    }
    assert!(
        layout
            .glyphs()
            .iter()
            .any(|g| g.flags & GLYPH_GENERATED != 0),
        "expected automatic hyphenation"
    );
    assert_pager_matches(doc, font, &cfg, &layout);
}

#[test]
fn ruby_and_hyphenated_word_on_same_line_keep_both_annotation_and_hyphen() {
    let font = primary_font();
    let doc = epub_with_body(
        "<p><ruby>AA<rt>B</rt></ruby> AAAAAA</p>",
        "html,body,p{margin:0;padding:0;font-size:14px;line-height:20px} body{hyphens:auto}",
    );
    // Available width 42px fits ruby (14px) + space (7px) + "AA-" (21px).
    let cfg = narrow_config(62.0, Some(en_hyphenator()));
    let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).expect("layout");
    assert_all_visible_bytes_covered(&doc, &layout);
    assert!(
        layout.glyphs().iter().any(|g| g.codepoint == 'B' as u32),
        "ruby annotation glyph missing"
    );
    assert!(
        layout
            .glyphs()
            .iter()
            .any(|g| g.flags & GLYPH_GENERATED != 0),
        "generated hyphen on ruby line must not be dropped"
    );
    assert_pager_matches(doc, font, &cfg, &layout);
}

#[test]
fn hyphenator_never_merges_or_overwrites_adjacent_ruby_group() {
    let font = primary_font();
    let doc = epub_with_body(
        "<p>AAAA<ruby>AA<rt>B</rt></ruby>AAAAAA</p>",
        "html,body,p{margin:0;padding:0;font-size:14px;line-height:20px} body{hyphens:auto}",
    );
    let cfg = narrow_config(55.0, Some(en_hyphenator()));
    let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).expect("layout");
    assert_all_visible_bytes_covered(&doc, &layout);
    assert!(
        layout.glyphs().iter().any(|g| g.codepoint == 'B' as u32),
        "ruby annotation glyph missing"
    );
    assert_pager_matches(doc, font, &cfg, &layout);
}

#[test]
fn ruby_inside_inline_wrapper_with_following_block_keeps_all_glyphs() {
    let font = primary_font();
    let doc = epub_with_body(
        "<div><span>AAAA <ruby>AA<rt>B</rt></ruby><p>CCCCCC</p></span></div>",
        "html,body,div,p{margin:0;padding:0;font-size:14px;line-height:20px} body{hyphens:auto}",
    );
    for hyp in [None, Some(en_hyphenator())] {
        let cfg = narrow_config(55.0, hyp);
        let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).expect("layout");
        assert_all_visible_bytes_covered(&doc, &layout);
        assert!(
            layout.glyphs().iter().any(|g| g.codepoint == 'B' as u32),
            "ruby annotation glyph missing"
        );
        assert!(
            layout.glyphs().iter().any(|g| g.codepoint == 'C' as u32),
            "following block glyphs missing"
        );
        assert_pager_matches(doc.clone(), font.clone(), &cfg, &layout);
    }
}
