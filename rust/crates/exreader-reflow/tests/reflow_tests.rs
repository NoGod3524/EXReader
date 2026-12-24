// SPDX-License-Identifier: MIT

//! Comprehensive end-to-end tests for `exreader-reflow`:
//! graphics canvas, image codecs, text segmentation, BiDi, vertical/horizontal
//! OpenType shaping, variable/color fonts, hyphenation, font manager discovery
//! & fallback chains, CSS cascade, images, tables, floats, fixed viewports,
//! themes, selection, hit testing, bounded chapter pagers, sessions, synthetic
//! TOC pages, publication warmup, and incremental editing reflow.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use exreader_core::bitmap::{Bitmap, PixelFormat};
use exreader_core::document::{
    Attribute, ChapterInput, Document, DocumentInput, NodeInput, NodeKind,
};
use exreader_core::error::{Control, Status};
use exreader_core::source::MemorySource;
use exreader_core::text::Direction;
use exreader_formats::open;
use exreader_reflow::{
    BOX_BORDER, BOX_DASHED, BOX_DOTTED, BOX_DOUBLE, BidiAnalysis, BlendMode, BlockKind, BoxKind,
    Canvas, CanvasConfig, ChapterOptions, DRAW_FILL, DRAW_STROKE, DrawStyle, EditDoc, EditPager,
    FONT_LOCATION_OPTIONAL, FONT_SCRIPT_CJK, FONT_SCRIPT_LATIN, FONT_STYLE_ITALIC,
    FONT_STYLE_REGULAR, FillRule, FontCacheStatus, FontColorKind, FontCoordinate, FontInput,
    FontLocation, FontLocationKind, FontManager, FontManagerOptions, FontSet, FontSkipReason,
    FontStep, GLYPH_COMBINED, GLYPH_GENERATED, GLYPH_HIDDEN, GLYPH_MISSING, GLYPH_SIDEWAYS,
    GLYPH_VERTICAL, HyphenBreak, HyphenCasePolicy, HyphenPatternInput, Hyphenator, Layout,
    LayoutBox, LayoutConfig, LayoutOptions, Line, Page, PageKind, PaintCmd, PaintKind, PathSegment,
    PositionedInput, PositionedPage, Publication, RangeUnit, ReaderStyle, Session, ShapeOptions,
    TextPosition, Theme, TocPageOptions, WritingMode, bidi_mirror, decode_image, decode_image_page,
    glyph_matrix, image_page_count, image_page_dimensions, ot_tag, publication_warmup,
    reader_style_config, render_page, render_page_background, render_page_ex,
    render_page_with_selection, render_page_with_theme, text_analyze, toc_pages_create,
    toc_pages_entries, toc_pages_entry_at, toc_pages_entry_for_offset, toc_pages_label,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn fixtures() -> PathBuf {
    repo_root().join("tests").join("fixtures")
}

fn load_font(rel: &str) -> Arc<FontSet> {
    let p = fixtures().join(rel);
    Arc::new(FontSet::open(&p).unwrap_or_else(|e| panic!("open font {rel}: {e}")))
}

fn load_fallback_fonts() -> Arc<FontSet> {
    let latin = fs::read(fixtures().join("font_manager/latin-serif.ttf")).expect("latin");
    let cjk = fs::read(fixtures().join("font_manager/cjk-serif.ttf")).expect("cjk");
    let prim = fs::read(fixtures().join("fonts/primary.ttf")).expect("primary");
    Arc::new(
        FontSet::create(&[
            FontInput::from_vec(prim, 0),
            FontInput::from_vec(latin, 0),
            FontInput::from_vec(cjk, 0),
        ])
        .expect("fallback FontSet"),
    )
}

fn simple_doc(text: &str, id: Option<&str>) -> Document {
    let attrs = id
        .map(|v| vec![Attribute::new("id", v)])
        .unwrap_or_default();
    Document::create(&DocumentInput {
        title: "Reflow Test".to_owned(),
        nodes: vec![
            NodeInput {
                kind: NodeKind::Document,
                parent: None,
                name: None,
                text: None,
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Chapter,
                parent: Some(0),
                name: None,
                text: None,
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Paragraph,
                parent: Some(1),
                name: Some("p".to_owned()),
                text: None,
                attributes: attrs,
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(2),
                name: None,
                text: Some(text.to_owned()),
                attributes: vec![],
            },
        ],
        chapters: vec![ChapterInput {
            id: "c1".to_owned(),
            path: "c1.xhtml".to_owned(),
            root: 1,
            in_reading_order: true,
        }],
        resources: vec![],
    })
    .expect("simple_doc")
}

fn count_non_bg_pixels(bm: &Bitmap, bg: [u8; 4]) -> usize {
    let mut n = 0usize;
    for y in 0..bm.height {
        for x in 0..bm.width {
            if let Some(p) = bm.pixel_rgba(x, y)
                && p != bg
            {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn graphics_canvas_blends_layers_paths_and_image_codecs() {
    // Fill + stroke + clip + all 16 blend modes + isolated layer.
    let mut canvas = Canvas::create(&CanvasConfig::rgba(64, 64, 0xffff_ffff)).expect("canvas");
    let rect = [
        PathSegment::move_to(8.0, 8.0),
        PathSegment::line_to(56.0, 8.0),
        PathSegment::line_to(56.0, 56.0),
        PathSegment::line_to(8.0, 56.0),
        PathSegment::close(),
    ];
    let style = DrawStyle {
        fill: 0xff00_0080,
        stroke: 0x0000_ffff,
        flags: DRAW_FILL | DRAW_STROKE,
        rule: FillRule::NonZero,
        ..DrawStyle::default()
    };
    canvas.save().expect("save");
    canvas
        .clip_path(&rect, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], FillRule::EvenOdd)
        .expect("clip");
    canvas
        .draw_path(&rect, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], &style)
        .expect("draw_path");
    canvas.restore().expect("restore");

    for mode in [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::ColorDodge,
        BlendMode::ColorBurn,
        BlendMode::HardLight,
        BlendMode::SoftLight,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ] {
        canvas.set_blend(mode).expect("set_blend");
        canvas
            .fill_rect(10.0, 10.0, 8.0, 8.0, 0x2060_a080)
            .expect("fill");
    }
    canvas
        .begin_layer(0.5, BlendMode::Multiply)
        .expect("begin_layer");
    canvas
        .fill_rect(0.0, 0.0, 32.0, 32.0, 0x4040_40ff)
        .expect("layer fill");
    canvas.end_layer(true).expect("end_layer");
    let bm = canvas.take().expect("take");
    assert_eq!((bm.width, bm.height, bm.channels), (64, 64, 4));
    assert!(count_non_bg_pixels(&bm, [255, 255, 255, 255]) > 1000);

    // Budget limit rejection & gray luminance output
    let mut small = Canvas::create(&CanvasConfig {
        width: 32,
        height: 32,
        channels: 1,
        background: 0xffff_ffff,
        mask_budget: 64,
    })
    .expect("gray canvas");
    assert_eq!(
        small
            .begin_layer(1.0, BlendMode::Normal)
            .unwrap_err()
            .status,
        Status::Limit
    );
    let gbm = small.take().expect("gray take");
    assert_eq!(gbm.channels, 1);
    assert_eq!(gbm.pixel_rgba(0, 0), Some([255, 255, 255, 255]));

    // Real image fixture decoding verified against tests/fixtures/images/MANIFEST.json
    let manifest_text =
        fs::read_to_string(fixtures().join("images/MANIFEST.json")).expect("manifest");
    let manifest: serde_json::Value = serde_json::from_str(&manifest_text).expect("manifest json");
    for sub in ["png", "bmp", "gif", "tiff", "webp", "avif"] {
        let cases = manifest["cases"][sub].as_object().expect("format cases");
        let mut valid_ok = 0usize;
        for (name, entry) in cases {
            let rel = entry["file"].as_str().expect("file");
            let bytes =
                fs::read(repo_root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"));
            let is_err = entry["error"].as_bool().unwrap_or(false);
            if is_err {
                let res = image_page_count(&bytes).and_then(|_| decode_image_page(&bytes, 0));
                assert!(res.is_err(), "expected corrupt {sub}/{name} to fail");
                continue;
            }
            let exp_w = entry["width"].as_u64().unwrap() as u32;
            let exp_h = entry["height"].as_u64().unwrap() as u32;
            let exp_pages = entry["pages"].as_u64().unwrap() as usize;
            let cnt = image_page_count(&bytes).unwrap_or_else(|e| panic!("count {rel}: {e}"));
            assert_eq!(cnt, exp_pages, "{rel} page count");
            let (w, h) =
                image_page_dimensions(&bytes, 0).unwrap_or_else(|e| panic!("dims {rel}: {e}"));
            assert_eq!((w, h), (exp_w, exp_h), "{rel} dims");
            if sub == "gif" && name == "expansion" {
                // Like the C reader: 4-frame 2600x2600 GIF probes as valid,
                // but decoding exceeds the 96 MiB expanded-frame budget.
                assert_eq!(cnt, 4);
                let err = decode_image_page(&bytes, 0).expect_err("GIF decode budget");
                assert_eq!(err.status, Status::Limit, "{rel}: {err}");
                assert_eq!(
                    decode_image(&bytes).expect_err("GIF decode budget").status,
                    Status::Limit
                );
                valid_ok += 1;
                continue;
            }
            let bm = decode_image_page(&bytes, 0).unwrap_or_else(|e| panic!("decode {rel}: {e}"));
            assert_eq!(
                (bm.width, bm.height, bm.channels),
                (exp_w, exp_h, 4),
                "{rel}"
            );
            assert_eq!(decode_image(&bytes).expect("decode 0").width, exp_w);
            if cnt > 1 {
                let p1 =
                    decode_image_page(&bytes, 1).unwrap_or_else(|e| panic!("decode p1 {rel}: {e}"));
                assert_eq!(p1.channels, 4);
            }
            valid_ok += 1;
        }
        assert!(
            valid_ok >= 1,
            "expected at least one decodable {sub} fixture"
        );
    }
    let _ = PixelFormat::Rgba8;
}

#[test]
fn text_segmentation_bidi_vertical_shaping_fonts_and_hyphenation() {
    // UAX #29 & UAX #14
    let sample = "Hello, 世界!\nLine two";
    let b = text_analyze(sample).expect("analyze");
    assert_eq!(b.len(), sample.len() + 1);
    assert_ne!(b[0] & 1, 0);
    assert_ne!(b[sample.len()] & 7, 0);

    // UAX #9 BiDi & mirroring
    let bidi = BidiAnalysis::analyze("abc אבג def", Direction::Ltr).expect("bidi");
    let ord = bidi.reorder(0, bidi.scalars().len()).expect("reorder");
    assert_eq!(ord.len(), bidi.scalars().len());
    assert_eq!(bidi_mirror('(' as u32), ')' as u32);
    assert_eq!(bidi_mirror('〈' as u32), '〉' as u32);
    assert_eq!(bidi.base_level(0), 0);

    // Vertical shaping parity across plain / vert / vrt2 fonts (tests/test_vertical.c).
    // Note: `vertical-{vert,vrt2}.ttf` encodes GPOS `vkrn` yAdvance=+100 (0x0064).
    // Standards-compliant OpenType/HarfBuzz (`harfrust`) subtracts yAdvance in TTB mode
    // (-1000 - 100 = -1100 -> -22px at 20px), whereas C `src/opentype.c:694` adds it (-18px).
    for (kind, expected_gid, expected_cjk_adv0) in [
        ("plain", 5u32, -20.0f32),
        ("vert", 8u32, -22.0f32),
        ("vrt2", 10u32, -22.0f32),
    ] {
        let font = load_font(&format!("fonts/vertical-{kind}.ttf"));
        let opts = ShapeOptions::new(20.0);
        let gv = font
            .shape_vertical(0, "\u{3008}", &opts)
            .expect("shape_vertical");
        assert_eq!(gv.len(), 1);
        assert_eq!(gv[0].glyph, expected_gid, "{kind}");
        assert!((gv[0].advance_x).abs() < 0.02);
        assert!((gv[0].advance_y - (-20.0)).abs() < 0.02);
        assert_ne!(gv[0].flags & GLYPH_VERTICAL, 0);

        let gh = font.shape(0, "\u{3008}", &opts).expect("shape horiz");
        assert_eq!(gh[0].glyph, 5);
        assert!((gh[0].advance_x - 12.0).abs() < 0.02);
        assert!((gh[0].advance_y).abs() < 0.02);

        let pair = font
            .shape_vertical(0, "\u{7532}\u{7532}", &opts)
            .expect("pair");
        assert_eq!(pair.len(), 2);
        assert!(
            (pair[0].advance_y - expected_cjk_adv0).abs() < 0.02,
            "{kind}: {}",
            pair[0].advance_y
        );
        assert!(
            (pair[1].advance_y - (-20.0)).abs() < 0.02,
            "{kind}: {}",
            pair[1].advance_y
        );

        // Cache hit tracking
        let _ = font.shape_vertical(0, "\u{3008}", &opts).expect("cached");
        let cs = font.cache_stats();
        assert!(cs.shaping_requests >= 3 && cs.shaping_hits >= 1);
    }

    // Variable font axes, color info/layers, outlines, CBDT bitmap, cosmic-text bridge
    let var_bytes = fs::read(fixtures().join("fonts/variable.ttf")).expect("var");
    let var_base = FontSet::create(&[FontInput::from_vec(var_bytes.clone(), 0)]).expect("var base");
    let axes = var_base.axes(0).expect("axes");
    if let Some(ax) = axes.first() {
        let mid = f64::midpoint(ax.minimum, ax.maximum);
        let var_inst = FontSet::create_variable(
            &[FontInput::from_vec(var_bytes, 0)],
            &[FontCoordinate {
                font_index: 0,
                tag: ax.tag,
                value: mid,
            }],
        )
        .expect("var inst");
        assert!((var_inst.axes(0).expect("inst axes")[0].value - mid).abs() < 0.01);
    }

    let color_font = load_font("fonts/color.ttf");
    let (pals, entries) = color_font.color_palettes(0).expect("palettes");
    assert!(pals > 0 && entries > 0);
    let _ = color_font.color_info(0, 1);

    let colrv1 = load_font("fonts/colrv1.ttf");
    let mut found_v1 = false;
    for gid in 0..32u32 {
        if let Ok(info) = colrv1.color_info(0, gid)
            && info.kind == FontColorKind::ColrV1
        {
            found_v1 = true;
            break;
        }
    }
    assert!(found_v1, "expected COLR v1 glyph in colrv1.ttf");

    let primary = load_font("fonts/primary.ttf");
    let mut found_outline = false;
    for ch in ['A', 'a', '0'] {
        if let Some((_, gid)) = primary.map_fallback(ch as u32)
            && !primary.glyph_outline(0, gid).expect("outline").is_empty()
        {
            found_outline = true;
            break;
        }
    }
    assert!(found_outline);
    let cosmic_fs = primary.to_cosmic_font_system();
    assert!(!cosmic_fs.db().is_empty());

    let cbdt = load_font("fonts/cbdt.ttf");
    let mut found_bm = false;
    for gid in 0..16u32 {
        if let Ok(Some(img)) = cbdt.glyph_image(0, gid, 32.0) {
            assert!(img.bitmap.width > 0 && img.bitmap.height > 0);
            found_bm = true;
            break;
        }
    }
    assert!(found_bm, "expected CBDT color bitmap glyph");

    // Hyphenation (TeX patterns + callback + discretionary + raw TeX rejection)
    let hyph = Hyphenator::from_patterns(
        &[HyphenPatternInput {
            language: "en".to_owned(),
            patterns: "LEFTHYPHENMIN 2\nRIGHTHYPHENMIN 2\nhy1phen\n".to_owned(),
            left_min: 0,
            right_min: 0,
        }],
        0,
        HyphenCasePolicy::Literal,
    )
    .expect("hyph");
    let breaks = hyph.breaks("en-US", "hyphen", None).expect("breaks");
    assert_eq!(breaks[2], 1, "expected break at hy-phen: {breaks:?}");
    assert_eq!(
        Hyphenator::from_patterns(
            &[HyphenPatternInput {
                language: "en".to_owned(),
                patterns: "\\patterns{a1b}".to_owned(),
                left_min: 0,
                right_min: 0,
            }],
            0,
            HyphenCasePolicy::Literal
        )
        .unwrap_err()
        .status,
        Status::Format
    );
    let disc = Hyphenator::from_discretionary(Arc::new(|_, w, _| {
        Ok(vec![HyphenBreak {
            point: 2.min(w.len()),
            start: 2.min(w.len()),
            end: 2.min(w.len()),
            before: "k".to_owned(),
            after: "k".to_owned(),
        }])
    }));
    assert_eq!(disc.query("de", "baker", None).expect("disc").len(), 1);
    let _ = ot_tag(b'w', b'g', b'h', b't');
}

#[test]
fn font_manager_discovery_chains_cache_and_config() {
    let fm_dir = fixtures().join("font_manager");
    let tmp = std::env::temp_dir().join("exreader_fm_test");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let cache_path = tmp.join("index.json");

    let opts = FontManagerOptions {
        locations: vec![
            FontLocation::directory(&fm_dir),
            FontLocation {
                path: tmp.join("missing_optional"),
                kind: FontLocationKind::Directory,
                flags: FONT_LOCATION_OPTIONAL,
            },
        ],
        fallback_families: vec!["EXR FM CJK Serif".to_owned(), "EXR FM CJK Sans".to_owned()],
        serif_families: Some("EXR FM Latin Serif".to_owned()),
        sans_serif_families: Some("EXR FM CJK Sans".to_owned()),
        cache_path: Some(cache_path.clone()),
        flags: 0,
    };
    let mgr = FontManager::create(&opts).expect("create fm");
    let sum = mgr.summary();
    assert!(sum.faces >= 6 && sum.families >= 3);
    assert_eq!(sum.cache, FontCacheStatus::Miss);
    assert!(sum.cache_written);
    assert!(mgr.has_family("exr fm latin serif"));
    let mut saw_missing = false;
    let mut saw_not_font = false;
    let mut idx = 0usize;
    while let Some(sk) = mgr.skip(idx) {
        if sk.reason == FontSkipReason::Missing {
            saw_missing = true;
        }
        if sk.reason == FontSkipReason::NotFont {
            saw_not_font = true;
        }
        idx += 1;
    }
    assert!(saw_missing, "expected optional missing dir skip");
    assert!(
        saw_not_font,
        "expected non-font skips in font_manager fixture dir"
    );

    // Script coverage & pick steps
    let p_lat = mgr
        .pick("EXR FM Latin Serif", FONT_STYLE_REGULAR, 'A' as u32)
        .expect("pick A");
    assert_eq!(p_lat.step, FontStep::Requested);
    assert_ne!(
        mgr.face(p_lat.face.unwrap()).unwrap().scripts & FONT_SCRIPT_LATIN,
        0
    );

    let p_cjk = mgr
        .pick("EXR FM Latin Serif", FONT_STYLE_REGULAR, 0x4e2d)
        .expect("pick 中");
    assert_eq!(p_cjk.step, FontStep::Fallback);
    assert_ne!(
        mgr.face(p_cjk.face.unwrap()).unwrap().scripts & FONT_SCRIPT_CJK,
        0
    );

    let p_it = mgr
        .pick("EXR FM CJK Serif", FONT_STYLE_ITALIC, 0x03b1)
        .expect("pick alpha");
    assert!(p_it.face.is_some());

    // Materialize usable FontSet from chain
    let (fs_chain, map) = mgr
        .create_font("EXR FM Latin Serif", FONT_STYLE_REGULAR)
        .expect("create_font");
    assert!(!map.is_empty() && fs_chain.count() == map.len());

    // Cache hit on reload
    let mgr2 = FontManager::create(&opts).expect("reload fm");
    assert_eq!(mgr2.summary().cache, FontCacheStatus::Hit);
    assert_eq!(mgr2.summary().parsed_files, 0);

    // Config file loader
    let cfg_path = tmp.join("fonts.cfg");
    fs::write(
        &cfg_path,
        format!(
            "version = 1\nfont_dir = {}\nfallback = EXR FM CJK Serif\nserif = EXR FM Latin Serif\n",
            fm_dir.display()
        ),
    )
    .expect("write cfg");
    let mgr3 = FontManager::open(&cfg_path).expect("open cfg");
    assert!(mgr3.face_count() >= 6);

    // Missing required location returns EXR_IO naming the path
    let err = FontManager::create(&FontManagerOptions {
        locations: vec![FontLocation::directory(tmp.join("does_not_exist"))],
        ..FontManagerOptions::default()
    })
    .unwrap_err();
    assert_eq!(err.status, Status::Io);
    assert!(err.message.contains("does_not_exist"));
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn layout_vertical_rtl_tables_themes_hit_and_positioned_roundtrip() {
    // 1. Vertical RL & LR layout + text-orientation + tate-chu-yoko + glyph_matrix + hit_test
    let vfont = load_font("fonts/vertical-vrt2.ttf");
    let vtext = "\u{7532}A\u{3008}\u{3001}\u{7532}A\u{3008}\u{3001}\u{7532}A\u{3008}\u{3001}\u{7532}A\u{3008}\u{3001}\u{7532}A\u{3008}\u{3001}";
    let vdoc = simple_doc(vtext, Some("body"));
    for (mode_css, expected_wm, expect_left) in [
        (
            "#body {writing-mode:vertical-rl}",
            WritingMode::VerticalRl,
            false,
        ),
        (
            "#body {writing-mode:vertical-lr}",
            WritingMode::VerticalLr,
            true,
        ),
    ] {
        let cfg = LayoutConfig {
            page: LayoutOptions {
                width: 100.0,
                height: 140.0,
                margin: 10.0,
                font_size: 20.0,
                line_height: 1.2,
                paragraph_spacing: 0.0,
            },
            user_css: Some(mode_css.to_owned()),
            ..LayoutConfig::default()
        };
        let lay = Layout::create_ex(&vdoc, Some(Arc::clone(&vfont)), &cfg, None).expect("vlay");
        assert_eq!(lay.writing_mode(), expected_wm);
        assert!(!lay.pages().is_empty() && !lay.glyphs().is_empty());
        for g in lay.glyphs() {
            assert_ne!(g.flags & GLYPH_VERTICAL, 0);
            let m = glyph_matrix(g).expect("matrix");
            if (g.flags & GLYPH_SIDEWAYS) != 0 {
                assert!(m[0] == 0.0 && m[3] == 0.0 && m[1] > 0.0 && m[2] > 0.0);
            } else {
                assert!(m[0] > 0.0 && m[3] < 0.0);
            }
            if g.codepoint == 0x7532 {
                assert_eq!(g.flags & GLYPH_SIDEWAYS, 0);
            }
            if g.codepoint == 'A' as u32 {
                assert_ne!(g.flags & GLYPH_SIDEWAYS, 0);
            }
            if g.codepoint == 0x3008 {
                assert_eq!(
                    g.flags & GLYPH_SIDEWAYS,
                    0,
                    "vrt2 substitutes U+3008 upright"
                );
            }
        }
        if lay.lines().len() >= 2 && lay.lines()[0].page == lay.lines()[1].page {
            if expect_left {
                assert!(lay.lines()[1].x > lay.lines()[0].x);
            } else {
                assert!(lay.lines()[1].x < lay.lines()[0].x);
            }
        }
        let img = render_page(&lay, Some(&vfont), 0).expect("render v");
        assert!(count_non_bg_pixels(&img, [255, 255, 255, 255]) > 0);
    }

    // text-orientation: upright / sideways & tate-chu-yoko
    let odoc = simple_doc("\u{7532}A", Some("body"));
    let up_lay = Layout::create_ex(
        &odoc,
        Some(Arc::clone(&vfont)),
        &LayoutConfig {
            page: LayoutOptions {
                width: 100.0,
                height: 140.0,
                margin: 10.0,
                font_size: 20.0,
                line_height: 1.2,
                paragraph_spacing: 0.0,
            },
            user_css: Some("#body {writing-mode:vertical-rl;text-orientation:upright}".to_owned()),
            ..LayoutConfig::default()
        },
        None,
    )
    .expect("upright");
    assert!(
        up_lay
            .glyphs()
            .iter()
            .all(|g| (g.flags & GLYPH_SIDEWAYS) == 0)
    );

    let tcy_doc = Document::create(&DocumentInput {
        title: "TCY".to_owned(),
        nodes: vec![
            NodeInput {
                kind: NodeKind::Document,
                parent: None,
                name: None,
                text: None,
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Chapter,
                parent: Some(0),
                name: None,
                text: None,
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Paragraph,
                parent: Some(1),
                name: Some("p".to_owned()),
                text: None,
                attributes: vec![Attribute::new("style", "writing-mode:vertical-rl")],
            },
            NodeInput {
                kind: NodeKind::Element,
                parent: Some(2),
                name: Some("span".to_owned()),
                text: None,
                attributes: vec![Attribute::new("style", "text-combine-upright:all")],
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(3),
                name: None,
                text: Some("12".to_owned()),
                attributes: vec![],
            },
        ],
        chapters: vec![ChapterInput {
            id: "tcy".to_owned(),
            path: "tcy.xhtml".to_owned(),
            root: 1,
            in_reading_order: true,
        }],
        resources: vec![],
    })
    .expect("tcy");
    let tcy_lay = Layout::create(
        &tcy_doc,
        Some(vfont),
        Some(LayoutOptions {
            width: 100.0,
            height: 140.0,
            margin: 10.0,
            font_size: 20.0,
            line_height: 1.2,
            paragraph_spacing: 0.0,
        }),
    )
    .expect("tcy lay");
    assert!(
        tcy_lay
            .glyphs()
            .iter()
            .any(|g| (g.flags & GLYPH_COMBINED) != 0)
    );

    // 2. RTL Arabic/Hebrew EPUB fixtures
    let fallback = load_fallback_fonts();
    for rtl_ep in [
        "rtl/arabic-journey.epub",
        "rtl/hebrew-journey.epub",
        "rtl/native-mixed-ar.epub",
    ] {
        let p = fixtures().join(rtl_ep);
        if p.exists() {
            let doc = open(&p).unwrap_or_else(|e| panic!("open {rtl_ep}: {e}"));
            let lay = Layout::create(&doc, Some(Arc::clone(&fallback)), None).expect("rtl lay");
            assert_ne!(lay.pages(), []);
            let bm = render_page(&lay, None, 0).expect("rtl render");
            assert_eq!((bm.width, bm.height), (720, 1040));
        }
    }

    // 3. Themes, selection highlight, exact hit testing, and ReaderStyle
    let doc = simple_doc("Hello world reader theme test.", None);
    let (cfg, _) = reader_style_config(
        &ReaderStyle::default(),
        400.0,
        300.0,
        1.0,
        &LayoutConfig::default(),
    )
    .expect("reader style");
    let lay = Layout::create_ex(&doc, Some(Arc::clone(&fallback)), &cfg, None).expect("theme lay");
    let light = render_page_with_theme(&lay, None, 0, 4, &Theme::light(), None).expect("light");
    let sepia = render_page_with_theme(&lay, None, 0, 4, &Theme::sepia(), None).expect("sepia");
    let dark = render_page_with_theme(&lay, None, 0, 4, &Theme::dark(), None).expect("dark");
    assert_eq!(light.pixel_rgba(0, 0), Some([255, 255, 255, 255]));
    assert_eq!(sepia.pixel_rgba(0, 0), Some([0xf4, 0xec, 0xd8, 255]));
    assert_eq!(dark.pixel_rgba(0, 0), Some([0x18, 0x1a, 0x1f, 255]));
    assert!(count_non_bg_pixels(&dark, [0x18, 0x1a, 0x1f, 255]) > 0);
    let sel_rects = lay.selection_rects(0, 0, 5);
    assert_ne!(sel_rects, [] as [[f32; 4]; 0]);
    let sel_bm = render_page_with_selection(&lay, None, 0, 4, &Theme::sepia(), &sel_rects, None)
        .expect("sel");
    assert_ne!(sel_bm.pixels, sepia.pixels);

    // Hit test inside first line vs far outside
    let l0 = lay.lines()[0];
    assert!(
        lay.hit_test_exact(0, 0, l0.x + 2.0, l0.y + l0.height * 0.5)
            .is_some()
    );
    assert!(lay.hit_test_exact(0, 0, 399.0, 299.0).is_none());
    let _ = TextPosition { part: 0, offset: 0 };

    // 4. Positioned layout round-trip exact pixel match
    let mut paints = Vec::new();
    let mut ppages = Vec::new();
    for p in lay.pages() {
        let ps = paints.len();
        for l in &lay.lines()[p.line_start..p.line_start + p.line_count] {
            for k in l.glyph_start..l.glyph_start + l.glyph_count {
                paints.push(PaintCmd {
                    kind: PaintKind::Glyph,
                    flags: 0,
                    index: k,
                });
            }
        }
        ppages.push(PositionedPage {
            width: lay.width(),
            height: lay.height(),
            content: *p,
            paint_start: ps,
            paint_count: paints.len() - ps,
        });
    }
    let pos_lay = Layout::create_positioned(
        Some(Arc::clone(&fallback)),
        PositionedInput {
            pages: ppages,
            glyphs: lay.glyphs().to_vec(),
            lines: lay.lines().to_vec(),
            boxes: lay.boxes().to_vec(),
            paints,
        },
        &LayoutConfig {
            page: LayoutOptions {
                width: lay.width(),
                height: lay.height(),
                margin: 0.0,
                ..LayoutOptions::default()
            },
            ..LayoutConfig::default()
        },
    )
    .expect("positioned");
    let bm_a = render_page(&lay, None, 0).expect("a");
    let bm_b = render_page(&pos_lay, None, 0).expect("b");
    assert_eq!(bm_a.pixels, bm_b.pixels);

    // 5. Real table, border style, float, font-book, and multi-format ebooks
    for ep in [
        "table-border-solid.epub",
        "table-border-dashed.epub",
        "table-border-dotted.epub",
        "table-border-double.epub",
        "table-border-alpha.epub",
        "table-auto-span.epub",
        "float-left.epub",
        "float-right.epub",
        "font-book.epub",
        "sample.epub",
        "complex-text.epub",
        "rich.fb2",
        "rich.docx",
        "sample.rtf",
        "sample.mobi",
        "sample.html",
        "utf16.txt",
    ] {
        let p = fixtures().join(ep);
        if !p.exists() {
            continue;
        }
        let d = open(&p).unwrap_or_else(|e| panic!("open {ep}: {e}"));
        let l = Layout::create_ex(
            &d,
            Some(Arc::clone(&fallback)),
            &LayoutConfig {
                page: LayoutOptions {
                    width: 480.0,
                    height: 640.0,
                    margin: 24.0,
                    font_size: 18.0,
                    line_height: 1.5,
                    paragraph_spacing: 8.0,
                },
                ..LayoutConfig::default()
            },
            None,
        )
        .unwrap_or_else(|e| panic!("layout {ep}: {e}"));
        assert!(!l.pages().is_empty(), "{ep} empty pages");
        let bm =
            render_page_ex(&l, None, 0, 4, None).unwrap_or_else(|e| panic!("render {ep}: {e}"));
        assert_eq!((bm.width, bm.height), (480, 640));
        if ep == "table-border-dashed.epub" {
            assert!(l.boxes().iter().any(|b| (b.flags & BOX_DASHED) != 0));
        }
        if ep == "table-border-dotted.epub" {
            assert!(l.boxes().iter().any(|b| (b.flags & BOX_DOTTED) != 0));
        }
        if ep == "table-border-double.epub" {
            assert!(l.boxes().iter().any(|b| (b.flags & BOX_DOUBLE) != 0));
        }
        if ep == "table-border-solid.epub" {
            assert!(l.boxes().iter().any(|b| (b.flags & BOX_BORDER) != 0));
        }
        let _ = (bm, render_page_background);
    }
    let _ = (
        BlockKind::Body,
        BoxKind::Block,
        LayoutBox {
            kind: BoxKind::Block,
            node: 0,
            page: 0,
            resource: 0,
            start: 0,
            end: 0,
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            border_width: 0.0,
            background: 0,
            border_color: 0,
            flags: 0,
        },
        Line {
            start: 0,
            end: 0,
            glyph_start: 0,
            glyph_count: 0,
            y: 0.0,
            page: 0,
            x: 0.0,
            width: 0.0,
            height: 0.0,
        },
        Page {
            start: 0,
            end: 0,
            line_start: 0,
            line_count: 0,
            box_start: 0,
            box_count: 0,
        },
        GLYPH_HIDDEN,
        GLYPH_MISSING,
        GLYPH_GENERATED,
    );
}

#[test]
fn publication_pager_sessions_toc_pages_warmup_and_edit_reflow() {
    let font = load_fallback_fonts();
    let mut pub_doc = Publication::open(fixtures().join("sample.epub")).expect("open pub");
    assert_ne!(pub_doc.parts(), []);
    let spreads = pub_doc.spreads();
    assert_ne!(spreads, [] as [exreader_reflow::Spread; 0]);
    let hits = pub_doc.search_all("a", 0, None).expect("search");
    assert_ne!(hits, [] as [exreader_reflow::SearchResult; 0]);
    let expanded = pub_doc
        .range_expand(0, 0, 0, RangeUnit::Sentence)
        .expect("expand");
    assert!(expanded.1 >= expanded.0);

    // Bounded chapter pager: sequential next() vs cached get() + stats + CFI/Anchor/read_text
    let cfg = LayoutConfig {
        page: LayoutOptions {
            width: 320.0,
            height: 240.0,
            margin: 16.0,
            font_size: 16.0,
            line_height: 1.4,
            paragraph_spacing: 6.0,
        },
        ..LayoutConfig::default()
    };
    let mut pager = exreader_reflow::Pager::create_publication_chapter(
        &pub_doc,
        0,
        Some(Arc::clone(&font)),
        &cfg,
        Some(ChapterOptions::default()),
    )
    .expect("pager");
    let mut seq = Vec::new();
    while let Some(p) = pager.next(None).expect("next") {
        seq.push(p);
    }
    assert!(!seq.is_empty());
    assert!(pager.chapter_statistics().node_count > 0);
    let mut collected = String::new();
    let total_bytes = pager.chapter_statistics().projection_bytes;
    pager
        .read_text(
            0,
            total_bytes,
            |s| {
                collected.push_str(s);
                Ok(())
            },
            None,
        )
        .expect("read_text");
    assert_eq!(collected.len(), total_bytes);

    let mut rand_pager = exreader_reflow::Pager::create_publication_chapter(
        &pub_doc,
        0,
        Some(Arc::clone(&font)),
        &cfg,
        None,
    )
    .expect("rand pager");
    rand_pager.set_cache(2, 4 * 1024 * 1024).expect("set_cache");
    rand_pager
        .set_checkpoints(8, 1024 * 1024, 1)
        .expect("checkpoints");
    let p0 = rand_pager.get(0, None).expect("get 0").pages()[0];
    assert_eq!(p0.start, seq[0].pages()[0].start);
    let _ = rand_pager.get(0, None).expect("get 0 hit");
    assert_eq!(rand_pager.cache_stats().hits, 1);

    // TXT streaming pager
    let txt_bytes = fs::read(fixtures().join("utf16.txt")).expect("utf16");
    let src = MemorySource::from_vec(txt_bytes);
    let mut txt_pager =
        exreader_reflow::Pager::create_txt(&src, Some(Arc::clone(&font)), &cfg).expect("txt pager");
    assert!(txt_pager.next(None).expect("txt p0").is_some());

    // Multi-part LRU Session
    let mut session =
        Session::create(pub_doc.clone(), Some(Arc::clone(&font)), &cfg, 2).expect("session");
    let (_, l0) = session.get(0, None).expect("session get 0");
    assert_ne!(l0.pages(), []);
    assert_eq!(session.cached(), 1);
    session.clear();
    assert_eq!(session.cached(), 0);

    // Synthetic TOC pages + warmup
    if let Some(toc_lay) = toc_pages_create(
        &mut pub_doc,
        Some(Arc::clone(&font)),
        &cfg,
        Some(&TocPageOptions::default()),
    )
    .expect("toc pages")
    {
        assert_eq!(toc_lay.page_kind(0), PageKind::Toc);
        assert_eq!(toc_pages_label(&toc_lay, 0), Some("i"));
        let (first, count) = toc_pages_entries(&toc_lay, 0).expect("entries");
        assert_eq!(first, 0);
        assert!(count >= 1);
        assert_eq!(toc_pages_entry_at(&toc_lay, 0, 20.0, 60.0), Some(0));
        let off = toc_lay.pages()[0].start;
        assert_eq!(toc_pages_entry_for_offset(&toc_lay, off), Some(0));
    }
    publication_warmup(&mut pub_doc, Some(&font), Some(&cfg), 2, None).expect("warmup");
    let cancelled = Control::with_cancel(&|| true);
    assert_eq!(
        publication_warmup(&mut pub_doc, Some(&font), Some(&cfg), 2, Some(&cancelled))
            .unwrap_err()
            .status,
        Status::Cancelled
    );

    // Incremental EditDoc & EditPager + view anchor capture/restore
    let mut edoc = EditDoc::new(
        "Edit Test",
        &[
            "First paragraph text.",
            "Second paragraph text.",
            "Third paragraph text.",
        ],
    );
    let b2 = edoc.blocks()[1].id;
    let b3 = edoc.blocks()[2].id;
    let mut epager = EditPager::create(&edoc, Some(Arc::clone(&font)), &cfg).expect("edit pager");
    let anchor = epager.anchor_capture(0, b3, 6).expect("capture");
    edoc.update_block(
        b2,
        "Updated second paragraph with much more text wrapping across lines.",
    )
    .expect("update");
    let repag = epager.layout_after(&edoc, b2).expect("layout_after");
    assert!(repag >= 1);
    let restored = epager.anchor_restore(&anchor).expect("restore");
    assert_eq!(restored.block_id, b3);
    assert_eq!(restored.byte_offset, 6);
    assert!(epager.reflow_statistics().revision > 1);
    assert!(edoc.undo());
    let _ = epager.layout_after(&edoc, 0).expect("undo layout");
    assert!(edoc.redo());
    let _ = epager.layout_after(&edoc, 0).expect("redo layout");
    // Stale anchor (>1 revision old) is rejected; fresh anchor before remove falls forward/backward cleanly.
    assert_eq!(
        epager.anchor_restore(&anchor).unwrap_err().status,
        Status::Argument
    );
    let before_del = epager
        .anchor_capture(0, b3, 6)
        .expect("capture before delete");
    edoc.remove_block(b3).expect("remove");
    let _ = epager.layout_after(&edoc, b3).expect("after remove");
    let after_del = epager.anchor_restore(&before_del).expect("restore deleted");
    assert_ne!(after_del.block_id, b3);

    // No-font layout remains usable for pagination, while rendering visible text fails with EXR_FONT.
    let vis_doc = simple_doc("Visible text without font.", None);
    let no_font_lay = Layout::create(&vis_doc, None, None).expect("metric-only layout");
    assert!(no_font_lay.font().is_none());
    let err = render_page(&no_font_lay, None, 0).expect_err("visible text requires font");
    assert_eq!(err.status, Status::Font);
    let ws_doc = simple_doc("   ", None);
    let ws_lay = Layout::create(&ws_doc, None, None).expect("whitespace layout");
    assert!(render_page(&ws_lay, None, 0).is_ok());
}
