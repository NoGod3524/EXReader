// SPDX-License-Identifier: MIT
//! Font selection and geometry across inline CSS, graphemes and bidi boundaries.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, LayoutOptions};
use std::{path::PathBuf, sync::Arc};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
}

fn fonts(names: &[&str]) -> Arc<FontSet> {
    let inputs = names
        .iter()
        .map(|name| FontInput::from_vec(std::fs::read(fixture(name)).unwrap(), 0))
        .collect::<Vec<_>>();
    Arc::new(FontSet::create(&inputs).unwrap())
}

fn config() -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width: 240.,
            height: 240.,
            margin: 8.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        ..Default::default()
    }
}

#[test]
fn embedded_styles_are_local_to_their_chapter() {
    let doc = exreader_formats::open(fixture("font-book.epub")).unwrap();
    let result =
        Layout::create_ex(&doc, Some(fonts(&["fonts/primary.ttf"])), &config(), None).unwrap();
    let g = result.glyphs();
    assert_eq!(
        g.iter().map(|v| v.font_index).collect::<Vec<_>>(),
        [1, 2, 3, 1, 4]
    );
    assert_eq!(g[1].flags & exreader_reflow::text::GLYPH_BOLD, 0);
    assert_eq!(g[2].flags & exreader_reflow::text::GLYPH_ITALIC, 0);
}

#[test]
fn common_font_and_source_range_cross_inline_styles() {
    let doc = exreader_formats::open_memory(
        Format::Html,
        "<html><body><p>a<span style='font-size:24px'>\u{301}</span></p></body></html>".as_bytes(),
    )
    .unwrap();
    let result = Layout::create_ex(
        &doc,
        Some(fonts(&["fonts/primary.ttf", "fonts/fallback.ttf"])),
        &config(),
        None,
    )
    .unwrap();
    let g = result.glyphs();
    assert_eq!(g.len(), 2);
    assert!(
        g.iter()
            .all(|g| (g.font_index, g.cluster_start, g.cluster_end) == (1, 0, 3))
    );
    assert_eq!((g[0].size, g[1].size, g[1].advance), (20., 24., 0.));
}

#[test]
fn rtl_indentation_is_on_the_leading_edge() {
    let doc=exreader_formats::open_memory(Format::Html,"<html><body><p dir='rtl' style='text-indent:20px;text-align:justify'>אב אב אב אב אב אב אב אב אב אב אב אב אב אב</p></body></html>".as_bytes()).unwrap();
    let result = Layout::create_ex(&doc, None, &config(), None).unwrap();
    let lines = result.lines();
    assert!(lines.len() > 1);
    assert_eq!(lines[0].x, 8.);
    assert_eq!(lines[0].width, 204.);
    let last = lines.last().unwrap();
    assert!((last.x + last.width - 232.).abs() < 0.01);
}

#[test]
fn legacy_pairs_keep_nominal_advance_and_move_pen() {
    let doc = exreader_formats::open_memory(
        Format::Html,
        "<html><body><p style='text-indent:0'>A甲</p></body></html>".as_bytes(),
    )
    .unwrap();
    // Original SDK exr_layout_glyphs, fallback.ttf followed by primary.ttf:
    // ppem, nominal advance, distance between the two pen positions.
    let font = fonts(&["fonts/fallback.ttf", "fonts/primary.ttf"]);
    for (size, advance, distance) in [(16., 14., 11.), (20., 18., 13.), (30., 27., 18.)] {
        let mut cfg = config();
        cfg.page.font_size = size;
        let result = Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg, None).unwrap();
        let g = result.glyphs();
        assert_eq!((g[0].advance, g[1].advance), (advance, advance));
        assert_eq!(g[1].x - g[0].x, distance);
    }
}

#[test]
fn narrow_lines_shape_independently() {
    let doc = exreader_formats::open_memory(
        Format::Html,
        b"<html><body><p style='width:12px;text-align:right'>AV</p></body></html>",
    )
    .unwrap();
    let result = Layout::create_ex(
        &doc,
        Some(fonts(&["shaping/line-boundary.ttf"])),
        &config(),
        None,
    )
    .unwrap();
    assert_eq!(result.lines().len(), 2);
    for g in result.glyphs() {
        assert_eq!((g.advance, g.offset_x, g.x), (12., 0., 8.));
    }
}

#[test]
fn arabic_joiner_retains_logical_bytes_in_ligature() {
    let doc = exreader_formats::open_memory(
        Format::Html,
        "<html><body><p>ل\u{200d}ا</p></body></html>".as_bytes(),
    )
    .unwrap();
    let result =
        Layout::create_ex(&doc, Some(fonts(&["shaping/shaping.ttf"])), &config(), None).unwrap();
    let g = result.glyphs();
    // The native library also keeps the hidden joiner behind the ligature.
    assert_eq!(g.len(), 2);
    for (g, id) in g.iter().zip([31, 34]) {
        assert_eq!((g.glyph, g.cluster_start, g.cluster_end), (id, 0, 7));
        assert_eq!(g.advance == 0., id == 34);
    }
}

#[test]
fn vertical_em_and_variation_selector_across_runs() {
    let font = fonts(&["fonts/uvs.ttf"]);
    let shaped = font
        .shape_vertical(
            0,
            "甲\u{e0100}",
            &exreader_reflow::text::ShapeOptions::new(100.),
        )
        .unwrap();
    assert_eq!((shaped[0].glyph, shaped[0].advance_y), (6, -100.));
    let doc = exreader_formats::open_memory(
        Format::Html,
        "<html><body><p>A<span style='font-size:24px'>\u{fe0f}</span></p></body></html>".as_bytes(),
    )
    .unwrap();
    let result = Layout::create_ex(&doc, Some(font), &config(), None).unwrap();
    assert_eq!(result.glyphs().len(), 1);
    assert_eq!(
        (result.glyphs()[0].glyph, result.glyphs()[0].cluster_end),
        (3, 4)
    );
}

#[test]
fn stem_break_keeps_later_conditional_spelling_change() {
    use exreader_reflow::text::{HyphenCasePolicy, HyphenPatternInput, Hyphenator};
    let input = HyphenPatternInput {
        language: "zk".to_owned(),
        patterns: ".abcdefg1hijk./gg=h,7,2\n.abcd1efgg.\nNEXTLEVEL\n.ab1cd.\n.hi1jk.".to_owned(),
        left_min: 1,
        right_min: 1,
    };
    let dictionary = Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Literal).unwrap();
    let mut cfg = config();
    cfg.page.width = 51.;
    cfg.page.font_size = 14.;
    cfg.hyphenator = Some(Arc::new(dictionary));
    let doc = exreader_formats::open_memory(
        Format::Html,
        b"<html><body><p lang='zk' style='hyphens:auto'>abcdefghijk</p></body></html>",
    )
    .unwrap();
    let result = Layout::create_ex(&doc, Some(fonts(&["fonts/primary.ttf"])), &cfg, None).unwrap();
    let visible: String = result
        .glyphs()
        .iter()
        .filter_map(|g| char::from_u32(g.codepoint))
        .filter(char::is_ascii_alphabetic)
        .collect();
    assert_eq!(visible, "abcdefgghijk");
}

#[test]
fn insertion_hit_includes_original_grapheme_end() {
    use exreader_reflow::text::{HyphenCasePolicy, HyphenPatternInput, Hyphenator};
    let input = HyphenPatternInput {
        language: "zz".to_owned(),
        patterns: ".aaaa1aaaa./aa=a,5,0".to_owned(),
        left_min: 1,
        right_min: 1,
    };
    let dictionary = Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Literal).unwrap();
    let mut cfg = config();
    cfg.page.width = 65.;
    cfg.page.font_size = 14.;
    cfg.hyphenator = Some(Arc::new(dictionary));
    let doc = exreader_formats::open_memory(
        Format::Html,
        b"<html><body><p lang='zz' style='hyphens:auto'>aaaaaaaa</p></body></html>",
    )
    .unwrap();
    let result = Layout::create_ex(&doc, Some(fonts(&["fonts/primary.ttf"])), &cfg, None).unwrap();
    let at = result.lines()[1].glyph_start;
    let generated = result.glyphs()[at];
    let original = result.glyphs()[at + 1];
    assert_eq!(
        (generated.start, generated.end, generated.cluster_end),
        (4, 4, 5)
    );
    assert_eq!(
        result.hit_test(
            0,
            original.x + original.advance - 0.1,
            original.baseline - 2.
        ),
        Some(5)
    );
}

#[test]
fn dictionary_errors_leave_pager_unchanged() {
    use exreader_core::error::Status;
    use exreader_reflow::{
        pager::Pager,
        text::{GLYPH_GENERATED, HyphenCasePolicy, HyphenPatternInput, Hyphenator},
    };
    let doc = exreader_formats::open_memory(
        Format::Html,
        b"<html><body><p lang='en' style='hyphens:auto'>aaaaaaaa</p></body></html>",
    )
    .unwrap();
    let mut cfg = config();
    cfg.page.width = 51.;
    cfg.page.font_size = 14.;
    let mut pager =
        Pager::create(Arc::new(doc), Some(fonts(&["fonts/primary.ttf"])), &cfg).unwrap();
    let mut install = |patterns: &str| {
        let input = HyphenPatternInput {
            language: "en".to_owned(),
            patterns: patterns.to_owned(),
            left_min: 1,
            right_min: 1,
        };
        let dictionary =
            Hyphenator::from_sdk_patterns(&[input], 0, HyphenCasePolicy::Literal, None)?;
        pager.set_hyphenator(Some(Arc::new(dictionary)))
    };
    install("aa1aaaa aaaa1aa").unwrap();
    for unsupported in [r"\patterns{a1b}", "a=b", "COMPOUNDUNKNOWN", "NEXTWORD"] {
        assert_eq!(
            install(unsupported).unwrap_err().status,
            Status::Unsupported
        );
    }
    assert_eq!(install("a11b").unwrap_err().status, Status::Format);
    let page = pager.next(None).unwrap().unwrap();
    assert!(page.glyphs().iter().any(|g| g.flags & GLYPH_GENERATED != 0));
    assert_eq!(
        pager.set_hyphenator(None).unwrap_err().status,
        Status::Argument
    );
}

#[test]
fn logical_end_tracks_the_paragraph_direction() {
    let doc=exreader_formats::open_memory(Format::Html,"<html><body><p dir='rtl' style='text-align:end'>אב</p><p dir='ltr' style='text-align:end'>ab</p></body></html>".as_bytes()).unwrap();
    let result = Layout::create_ex(&doc, None, &config(), None).unwrap();
    let lines = result.lines();
    assert_eq!(lines[0].x, 8.);
    assert_eq!(lines[1].x + lines[1].width, 232.);
}

#[test]
fn nested_float_cancel_restores_complete_page() {
    use exreader_core::error::{Control, Stage, Status};
    use exreader_reflow::Pager;
    let doc = exreader_formats::open(fixture("float-long-nested.epub")).unwrap();
    let mut cfg = config();
    cfg.page.margin = 20.;
    cfg.page.font_size = 14.;
    cfg.page.line_height = 20. / 14.;
    let mut pager =
        Pager::create(Arc::new(doc), Some(fonts(&["fonts/primary.ttf"])), &cfg).unwrap();
    pager.set_cache(1, 262_144).unwrap();
    pager.set_checkpoints(32, 1024 * 1024, 1).unwrap();
    let before = pager.get(2, None).unwrap().glyphs().to_vec();
    assert!(pager.stats().checkpoint_bytes > 0);
    let calls = std::cell::Cell::new(0);
    let control = Control {
        cancelled: Some(&|| calls.get() >= 8),
        progress: Some(&|stage, _, _| {
            if stage == Stage::Layout {
                calls.set(calls.get() + 1);
            }
        }),
    };
    assert!(matches!(pager.get(15,Some(&control)),Err(e) if e.status==Status::Cancelled));
    pager.get(1, None).unwrap();
    assert_eq!(pager.get(2, None).unwrap().glyphs(), before);
    assert!(pager.stats().restored_checkpoints > 0);
}

#[test]
fn joined_graphemes_cannot_escape_the_line_buffer_limit() {
    use exreader_core::error::Status;
    use exreader_reflow::Pager;
    let text = format!(
        "<html><body><p>{}</p></body></html>",
        "A\u{2060}".repeat(100_000)
    );
    let doc = exreader_formats::open_memory(Format::Html, text.as_bytes()).unwrap();
    let mut pager = Pager::create(
        Arc::new(doc),
        Some(fonts(&["fonts/primary.ttf"])),
        &config(),
    )
    .unwrap();
    assert!(
        matches!(pager.next(None),Err(e) if e.status==Status::Limit && e.message.contains("Line buffer"))
    );
}

#[test]
fn dictionary_normalization_preserves_combining_mark_offsets() {
    use exreader_reflow::text::{
        GLYPH_GENERATED, HyphenCasePolicy, HyphenPatternInput, Hyphenator,
    };
    let input = HyphenPatternInput {
        language: "fr".to_owned(),
        patterns: "é1té".to_owned(),
        left_min: 1,
        right_min: 1,
    };
    let dictionary = Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Literal).unwrap();
    let mut cfg = config();
    cfg.page.width = 51.;
    cfg.page.font_size = 14.;
    cfg.hyphenator = Some(Arc::new(dictionary));
    let doc = exreader_formats::open(fixture("hyphen-canonical.epub")).unwrap();
    let mut pager =
        exreader_reflow::Pager::create(Arc::new(doc), Some(fonts(&["fonts/primary.ttf"])), &cfg)
            .unwrap();
    let page = pager.next(None).unwrap().unwrap();
    let cuts = page
        .glyphs()
        .iter()
        .filter(|g| g.flags & GLYPH_GENERATED != 0)
        .map(|g| g.start)
        .collect::<Vec<_>>();
    assert_eq!(cuts.first(), Some(&3));
    assert!(cuts.iter().all(|&offset| offset % 8 == 3));
}

#[test]
fn punctuation_tailoring_does_not_change_unicode_analysis() {
    use exreader_reflow::text::{BOUNDARY_GLUE, BOUNDARY_LINE, text_analyze};
    let original = text_analyze("甲A ：乙").unwrap();
    assert_ne!(original[5] & BOUNDARY_LINE, 0);
    let doc = exreader_formats::open_memory(
        Format::Html,
        "<html><body><p style='text-indent:0;width:25px'>甲A <span>：乙</span></p></body></html>"
            .as_bytes(),
    )
    .unwrap();
    let result = Layout::create_ex(
        &doc,
        Some(fonts(&["fonts/cjk-punctuation.ttf"])),
        &config(),
        None,
    )
    .unwrap();
    let colon = result
        .glyphs()
        .iter()
        .find(|g| g.codepoint == 0xff1a)
        .unwrap();
    assert_eq!(
        colon.boundaries & u32::from(BOUNDARY_GLUE | BOUNDARY_LINE),
        u32::from(BOUNDARY_GLUE)
    );
}

#[test]
fn directional_replacements_resolve_earlier_neutrals_and_numbers() {
    use exreader_reflow::text::{
        GLYPH_GENERATED, HyphenCasePolicy, HyphenPatternInput, Hyphenator,
    };
    for (name, rule) in [
        ("bidi-leading", ".aaaa1aaaaaaaa./=אב1,1,5"),
        ("bidi-future-neutral", ".aaaa1aaaaaaaa./א1中=12א,1,5"),
        ("bidi-long", ".aaaa1aaaaaaaa./ا1中=12ا,4,2"),
    ] {
        let language = match name {
            "bidi-leading" => "ze",
            "bidi-long" => "zb",
            _ => "zf",
        };
        let input = HyphenPatternInput {
            language: language.to_owned(),
            patterns: rule.to_owned(),
            left_min: 1,
            right_min: 1,
        };
        let dictionary = Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Literal).unwrap();
        let mut cfg = config();
        cfg.page = LayoutOptions {
            width: 80.,
            height: 100.,
            margin: 10.,
            font_size: 14.,
            line_height: 20. / 14.,
            paragraph_spacing: 0.,
        };
        cfg.hyphenator = Some(Arc::new(dictionary));
        let doc = exreader_formats::open(fixture(&format!("hyphen-{name}.epub"))).unwrap();
        let mut pager = exreader_reflow::Pager::create(
            Arc::new(doc),
            Some(fonts(&["fonts/primary.ttf"])),
            &cfg,
        )
        .unwrap();
        let page = pager.next(None).unwrap().unwrap();
        let g = page.glyphs();
        match name {
            "bidi-leading" => assert!(g.iter().all(|g| g.codepoint == 49 && g.bidi_level == 2)),
            "bidi-long" => assert_eq!(
                g.iter()
                    .filter(|g| g.flags & GLYPH_GENERATED != 0 && g.start == 3)
                    .map(|g| (g.codepoint, g.bidi_level))
                    .collect::<Vec<_>>(),
                [(49, 2), (0x627, 1), (0x4e2d, 0)]
            ),
            _ => {
                assert!(g.iter().any(|g| g.codepoint == 43));
                assert!(
                    g.iter()
                        .filter(|g| g.codepoint == 43)
                        .all(|g| g.bidi_level == 1)
                );
            }
        }
    }
}

#[test]
fn case_expansion_keeps_its_anchor_and_wraps_before_trailing_space() {
    use exreader_reflow::text::{
        GLYPH_GENERATED, HyphenCasePolicy, HyphenPatternInput, Hyphenator,
    };
    let input=HyphenPatternInput{language:"de".to_owned(),patterns:".bbbb1bbbb./=abcdefghijklmnop,5,0 .abcd1efghijklmnopbbbb./d=ß,4,2 .ssfg1hijklmnopbbbb./g=ß,4,2 .ssij1klmnopbbbb.".to_owned(),left_min:1,right_min:1};
    let dictionary = Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Word).unwrap();
    let mut cfg = config();
    cfg.page = LayoutOptions {
        width: 80.,
        height: 100.,
        margin: 10.,
        font_size: 14.,
        line_height: 20. / 14.,
        paragraph_spacing: 0.,
    };
    cfg.hyphenator = Some(Arc::new(dictionary));
    let doc = exreader_formats::open(fixture("hyphen-case-insertion.epub")).unwrap();
    let mut pager =
        exreader_reflow::Pager::create(Arc::new(doc), Some(fonts(&["fonts/primary.ttf"])), &cfg)
            .unwrap();
    for expected in [
        ["BBBB-", "ABCD-", "SSFG-", "SSIJ-"],
        ["KLMNO", "PBBB", "B ", "BBBB-"],
    ] {
        let page = pager.next(None).unwrap().unwrap();
        let all = page.glyphs();
        let rows = page
            .lines()
            .iter()
            .map(|l| {
                all[l.glyph_start..l.glyph_start + l.glyph_count]
                    .iter()
                    .filter_map(|g| char::from_u32(g.codepoint))
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        assert_eq!(rows, expected);
        for g in all
            .iter()
            .filter(|g| g.flags & GLYPH_GENERATED != 0 && g.codepoint != 45)
        {
            assert_eq!(
                (g.start, g.end, g.cluster_start, g.cluster_end),
                (4, 4, 4, 5)
            );
            assert!(matches!(
                page.hit_test(0, g.x + 0.1, g.baseline - 2.),
                Some(4 | 5)
            ));
        }
    }
}

#[test]
fn unicode_glue_distinguishes_emergency_from_soft_breaks() {
    use exreader_reflow::text::{BOUNDARY_GLUE, BOUNDARY_GRAPHEME, BOUNDARY_LINE, text_analyze};
    let map = text_analyze("ab c").unwrap();
    assert_eq!(map[1], BOUNDARY_GRAPHEME);
    assert_eq!(map[2], BOUNDARY_GRAPHEME | BOUNDARY_GLUE);
    assert_eq!(map[3], BOUNDARY_GRAPHEME | BOUNDARY_LINE);
    let chinese = text_analyze("甲：乙").unwrap();
    assert_eq!(chinese[3], BOUNDARY_GRAPHEME | BOUNDARY_GLUE);
}

#[test]
fn decoration_propagates_but_can_be_removed_at_its_origin() {
    use exreader_reflow::text::{GLYPH_STRIKE, GLYPH_UNDERLINE};
    let doc=exreader_formats::open_memory(Format::Html,b"<html><body><p><u><span style='text-decoration:none'>f</span></u><s>i</s></p></body></html>").unwrap();
    let font = fonts(&["shaping/shaping.ttf"]);
    let mut cfg = config();
    let page = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
    let bits = GLYPH_UNDERLINE | GLYPH_STRIKE;
    let flags = page
        .glyphs()
        .iter()
        .map(|g| g.flags & bits)
        .collect::<Vec<_>>();
    assert_eq!(flags, [GLYPH_UNDERLINE, GLYPH_STRIKE]);
    cfg.user_css = Some("*{text-decoration:none}".to_owned());
    let plain = Layout::create_ex(&doc, Some(font), &cfg, None).unwrap();
    assert_eq!(plain.glyphs().len(), 1);
    assert_eq!(plain.glyphs()[0].flags & bits, 0);
}

#[test]
fn simple_font_uses_grid_fitted_baseline_and_synthetic_strength() {
    use exreader_reflow::text::{GLYPH_BOLD, GLYPH_SHAPED};
    let doc=exreader_formats::open_memory(Format::Html,b"<html><body><p style='font-size:32px;font-weight:bold;line-height:1.6;margin:0'>A</p></body></html>").unwrap();
    let page =
        Layout::create_ex(&doc, Some(fonts(&["fonts/primary.ttf"])), &config(), None).unwrap();
    let g = page.glyphs()[0];
    assert_eq!(g.flags & (GLYPH_BOLD | GLYPH_SHAPED), GLYPH_BOLD);
    assert_eq!(g.advance, 16. + 85. / 64.);
    assert!((g.baseline - 43.1).abs() < 0.001);
}

#[test]
fn myanmar_prebase_vowels_keep_their_syllable_and_stable_order() {
    let font = fonts(&["wp7/fonts/mymr-synthetic.ttf"]);
    let options = exreader_reflow::ShapeOptions {
        script: u32::from_be_bytes(*b"mymr"),
        ..Default::default()
    };
    let ids = |s: &str| font.shape(0, s, &options).unwrap()[0].glyph;
    let base = ids("\u{1000}");
    let pre = ids("\u{1031}");
    let post = ids("\u{102c}");
    let syllable = format!("\u{1000}{}", "\u{102c}\u{1031}".repeat(512));
    let shaped = font.shape(0, &syllable, &options).unwrap();
    assert_eq!(shaped.len(), 1025);
    assert!(shaped[..512].iter().all(|g| g.glyph == pre));
    assert_eq!(shaped[512].glyph, base);
    assert!(shaped[513..].iter().all(|g| g.glyph == post));
    assert!(
        shaped
            .iter()
            .all(|g| g.start == 0 && g.end == syllable.len())
    );
}

#[test]
fn cjk_punctuation_spacing_depends_on_the_committed_line() {
    let font = fonts(&["fonts/cjk-punctuation.ttf"]);
    let mut cfg = config();
    cfg.user_css = Some("p{margin:0;text-indent:0}".to_owned());
    let line = |width, text: &str| {
        let source = format!("<html><body><p style='width:{width}px'>{text}</p></body></html>");
        let doc = exreader_formats::open_memory(Format::Html, source.as_bytes()).unwrap();
        Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg, None).unwrap()
    };
    let full = line(83, "\u{7532}\u{3002}\u{7532}\u{7532}\u{7532}");
    assert_eq!(full.lines()[0].glyph_count, 4);
    assert!((full.lines()[0].width - 83.).abs() < 0.01);
    assert!((full.glyphs()[1].advance - 20.).abs() < 0.01);
    let narrow = line(70, "\u{7532}\u{3002}\u{7532}\u{7532}\u{7532}");
    assert_eq!(narrow.lines()[0].glyph_count, 4);
    assert!((narrow.glyphs()[1].advance - 10.).abs() < 0.01);
    let separated = line(100, "\u{3002}\u{202f}\u{300c}");
    assert_eq!(separated.glyphs()[1].glyph, 0);
    assert!(
        separated
            .glyphs()
            .iter()
            .all(|g| (g.advance - 20.).abs() < 0.01)
    );
    let terminal = line(80, "\u{300c}\u{7532}\u{3002}\u{300d}");
    assert!((terminal.glyphs()[0].offset_x + 10.).abs() < 0.01);
    assert!((terminal.lines()[0].width - 50.).abs() < 0.01);
}

#[test]
fn unstable_directional_providers_leave_the_page_cache_empty() {
    use exreader_core::error::Status;
    use exreader_reflow::text::{HyphenBreak, Hyphenator};
    use std::sync::atomic::{AtomicUsize, Ordering};

    for (oscillates, status) in [(true, Status::Limit), (false, Status::Format)] {
        let count = AtomicUsize::new(0);
        let cb = move |_: &str, word: &str, _: Option<&exreader_core::error::Control<'_>>| {
            if word != "abcdefghij" {
                return Ok(Vec::new());
            }
            let i = count.fetch_add(1, Ordering::Relaxed);
            let switched = if oscillates { i % 2 == 1 } else { i >= 2 };
            Ok(vec![HyphenBreak {
                point: 4,
                start: 0,
                end: 5,
                before: if switched { "\u{5d0}1" } else { "\u{627}1" }.to_owned(),
                after: "12\u{5d0}".to_owned(),
            }])
        };
        let doc = exreader_formats::open_memory(
            Format::Html,
            b"<html><body><p lang='zz' style='hyphens:auto'>abcdefghij</p></body></html>",
        )
        .unwrap();
        let mut cfg = config();
        cfg.page.width = 80.;
        cfg.hyphenator = Some(Arc::new(Hyphenator::from_discretionary(Arc::new(cb))));
        let mut pager = exreader_reflow::Pager::create(
            Arc::new(doc),
            Some(fonts(&["fonts/primary.ttf"])),
            &cfg,
        )
        .unwrap();
        let Err(err) = pager.get(0, None) else {
            panic!("unstable break reached a rendered page")
        };
        assert_eq!(err.status, status);
        assert_eq!(pager.cached_count(), 0);
    }
}

#[test]
fn discretionary_ligatures_reshape_both_sides_of_the_cut() {
    use exreader_reflow::text::{
        GLYPH_GENERATED, HyphenCasePolicy, HyphenPatternInput, Hyphenator,
    };
    let font = fonts(&["shaping/hyphen.ttf"]);
    for (word, rule, width, expected, lines) in [
        ("fififi", ".fi1fifi./f=fi,2,2", 11, 10.88, 3),
        (
            "\u{644}\u{627}\u{644}\u{627}\u{644}\u{627}",
            ".\u{644}\u{627}1\u{644}\u{627}\u{644}\u{627}./\u{644}\u{627}=\u{644},1,3",
            20,
            14.,
            2,
        ),
    ] {
        let mut cfg = config();
        cfg.page.font_size = 14.;
        let dict = Hyphenator::from_patterns(
            &[HyphenPatternInput {
                language: "zz".to_owned(),
                patterns: rule.to_owned(),
                left_min: 1,
                right_min: 1,
            }],
            0,
            HyphenCasePolicy::Literal,
        )
        .unwrap();
        cfg.hyphenator = Some(Arc::new(dict));
        let html = format!(
            "<html><body><p lang='zz' style='width:{width}px;hyphens:auto'>{word}</p></body></html>"
        );
        let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
        let result = Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg, None).unwrap();
        assert_eq!(result.lines().len(), lines);
        assert!((result.lines()[0].width - expected).abs() < 0.01);
        assert!(
            result
                .glyphs()
                .iter()
                .any(|g| g.flags & GLYPH_GENERATED != 0 && g.start < g.end)
        );
        assert!(
            result
                .glyphs()
                .iter()
                .all(|g| g.start <= g.end && g.end <= word.len())
        );
    }
}

#[test]
fn language_resets_and_manual_hyphens_survive_inline_boundaries() {
    use exreader_reflow::text::{
        GLYPH_GENERATED, GLYPH_HIDDEN, HyphenCasePolicy, HyphenPatternInput, Hyphenator,
    };
    let mut cfg = config();
    cfg.page.width = 51.;
    cfg.page.font_size = 14.;
    cfg.hyphenator = Some(Arc::new(
        Hyphenator::from_patterns(
            &[HyphenPatternInput {
                language: "en".to_owned(),
                patterns: "aa1aaaa aaaa1aa".to_owned(),
                left_min: 1,
                right_min: 1,
            }],
            0,
            HyphenCasePolicy::Literal,
        )
        .unwrap(),
    ));
    let font = fonts(&["fonts/primary.ttf"]);
    for (name, generated, soft) in [
        ("empty-lang", false, None),
        ("inline-optin", true, None),
        ("inline-none", false, None),
        ("manual", false, None),
        ("none", false, Some(false)),
        ("soft", false, Some(true)),
    ] {
        let doc = exreader_formats::open(fixture(&format!("hyphen-{name}.epub"))).unwrap();
        let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg, None).unwrap();
        assert_eq!(
            layout
                .glyphs()
                .iter()
                .any(|g| g.flags & GLYPH_GENERATED != 0),
            generated,
            "{name}"
        );
        assert_eq!(
            layout
                .glyphs()
                .iter()
                .find(|g| g.codepoint == 0xad)
                .map(|g| g.flags & GLYPH_HIDDEN == 0 && g.advance > 0.),
            soft,
            "{name}"
        );
    }
}

#[test]
fn upright_marks_trim_only_blank_edges() {
    let font = fonts(&["fonts/vertical-punctuation.ttf"]);
    let mut cfg = config();
    cfg.page.font_size = 28.;
    cfg.user_css = Some("body{writing-mode:vertical-rl}p{margin:0;text-indent:0}".to_owned());
    let doc = exreader_formats::open_memory(
        Format::Html,
        "<html><body><p>\u{300c}\u{7532}\u{3002}\u{3002}\u{3002}</p></body></html>".as_bytes(),
    )
    .unwrap();
    let layout = Layout::create_ex(&doc, Some(font), &cfg, None).unwrap();
    let glyphs = layout.glyphs();
    assert_eq!(glyphs.len(), 5);
    for (g, advance) in glyphs.iter().zip([14., 28., 14., 14., 28.]) {
        assert!((g.advance - advance).abs() < 0.01);
    }
    assert!(glyphs[0].offset_y < 0. && glyphs[0].offset_y > -14.);
}

#[test]
fn compact_checkpoints_replay_spliced_words_across_styled_nodes() {
    use exreader_reflow::text::{HyphenCasePolicy, HyphenPatternInput, Hyphenator};
    let mut cfg = config();
    cfg.page = LayoutOptions {
        width: 80.,
        height: 100.,
        margin: 10.,
        font_size: 14.,
        line_height: 20. / 14.,
        paragraph_spacing: 0.,
    };
    cfg.hyphenator = Some(Arc::new(
        Hyphenator::from_sdk_patterns(
            &[HyphenPatternInput {
                language: "zz".to_owned(),
                patterns: ".aaaa1aaaa./aa=aaa,4,2".to_owned(),
                left_min: 1,
                right_min: 1,
            }],
            0,
            HyphenCasePolicy::Literal,
            None,
        )
        .unwrap(),
    ));
    let font = fonts(&["fonts/primary.ttf"]);
    let doc = Arc::new(exreader_formats::open(fixture("hyphen-rewrite-inline.epub")).unwrap());
    let mut pager =
        exreader_reflow::Pager::create(Arc::clone(&doc), Some(Arc::clone(&font)), &cfg).unwrap();
    pager.set_cache(1, 256 * 1024).unwrap();
    pager.set_checkpoints(16, 1024 * 1024, 1).unwrap();
    let first = pager.get(7, None).unwrap().glyphs().to_vec();
    assert!(
        first
            .iter()
            .any(|g| g.flags & exreader_reflow::text::GLYPH_GENERATED != 0)
    );
    pager.get(0, None).unwrap();
    assert_eq!(pager.get(7, None).unwrap().glyphs(), first);
    assert!(pager.stats().restored_checkpoints > 0);
    assert!(pager.stats().checkpoint_bytes <= 1024 * 1024);
}

#[test]
fn xml_cells_use_authored_insets_while_html_keeps_ua_spacing() {
    let font = fonts(&["fonts/primary.ttf"]);
    let mut cfg = config();
    cfg.page.font_size = 14.;
    for (tag, inset) in [
        ("<html>", 4.),
        (
            "<?xml version='1.0'?><html xmlns='http://www.w3.org/1999/xhtml'>",
            0.,
        ),
    ] {
        let source = format!("{tag}<body><table><tr><td>a</td></tr></table></body></html>");
        let doc = exreader_formats::open_memory(Format::Html, source.as_bytes()).unwrap();
        let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg, None).unwrap();
        let cell = layout
            .boxes()
            .iter()
            .find(|b| b.kind == exreader_reflow::BoxKind::Cell)
            .unwrap();
        assert!((layout.glyphs()[0].x - cell.x - inset).abs() < 0.01);
    }
}
