// SPDX-License-Identifier: MIT

//! Float placement in CSS content coordinates, including pager replay.

use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::path::Path;
use std::sync::Arc;

fn layouts(case: &str) -> (Layout, Pager) {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    let font = Arc::new(FontSet::open(fixtures.join("fonts/primary.ttf")).expect("primary font"));
    let doc = Arc::new(
        exreader_formats::open(fixtures.join(format!("float-{case}.epub"))).expect("float fixture"),
    );
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 240.0,
            height: 240.0,
            margin: 20.0,
            font_size: 14.0,
            line_height: 20.0 / 14.0,
            paragraph_spacing: 0.0,
        },
        ..LayoutConfig::default()
    };
    let whole =
        Layout::create_ex(&doc, Some(Arc::clone(&font)), &config, None).expect("whole layout");
    let mut pager = Pager::create(doc, Some(font), &config).expect("pager");
    let page = pager.get(0, None).expect("first page");
    let first = whole.pages()[0];
    assert_eq!(page.lines(), &whole.lines()[..first.line_count], "{case}");
    assert!(whole.lines().iter().all(|line| line.glyph_count > 0));
    (whole, pager)
}

fn layout(case: &str) -> Layout {
    layouts(case).0
}

#[test]
fn occupied_edges_define_text_clips_until_the_float_ends() {
    for (name, left, right) in [
        ("left", 100.0, 220.0),
        ("right", 20.0, 140.0),
        ("both", 80.0, 160.0),
        ("same", 140.0, 220.0),
    ] {
        let page = layout(name);
        let first = &page.lines()[0];
        let g = &page.glyphs()[first.glyph_start];
        assert_eq!((g.clip_left, g.clip_right), (left, right), "{name}");
        let last = page.lines().last().expect("last line");
        let glyph = &page.glyphs()[last.glyph_start];
        assert_eq!(
            (last.x, glyph.clip_left, glyph.clip_right),
            (20.0, 20.0, 220.0),
            "{name}"
        );
    }
}

#[test]
fn stacked_floats_and_clearance_respect_physical_edges() {
    let stacked = layout("stack");
    let boxes = stacked.boxes();
    assert!((boxes[0].y + boxes[0].height - boxes[1].y).abs() < f32::EPSILON);
    assert!((stacked.lines()[0].x - 140.0).abs() < f32::EPSILON);
    let cleared = layout("clear-br");
    assert!((cleared.lines()[1].y - 80.0).abs() < f32::EPSILON);
    let margins = layout("margins");
    let image = margins
        .boxes()
        .iter()
        .find(|b| b.kind == exreader_reflow::BoxKind::Image)
        .expect("image");
    assert_eq!(
        (image.x, image.y, margins.lines()[0].x),
        (36.0, 30.0, 128.0)
    );
    let table = layout("normal-table");
    assert!((table.lines()[0].x - 100.0).abs() < f32::EPSILON);
}

#[test]
fn automatic_width_uses_text_and_percentage_insets_once() {
    let auto = layout("auto-percent");
    assert!((auto.boxes()[0].width - 41.0).abs() < f32::EPSILON);
    let capped = layout("max-percent");
    assert!((capped.boxes()[0].width - 60.0).abs() < f32::EPSILON);
}

#[test]
fn streamed_float_preserves_table_fragments_and_nonmonotonic_sources() {
    let (whole, mut pager) = layouts("bfc-stream");
    let fragments = whole
        .boxes()
        .iter()
        .filter(|b| b.kind == exreader_reflow::BoxKind::Block && (b.x - 100.0).abs() < 0.01)
        .collect::<Vec<_>>();
    assert!(fragments.len() > 20);
    assert!(fragments.iter().all(|b| (b.width - 100.0).abs() < 0.01));
    assert_eq!(
        whole
            .glyphs()
            .iter()
            .filter(|g| g.codepoint == u32::from(b'A'))
            .count(),
        3350
    );
    pager.set_cache(1, 262_144).expect("page budget");
    pager
        .set_checkpoints(32, 1_048_576, 1)
        .expect("checkpoints");
    for page in [20, 15, 2, 11, 0, 20, 4] {
        let replay = pager.get(page, None).expect("replayed page");
        let expected = whole
            .glyphs()
            .iter()
            .filter(|g| g.page == page)
            .map(|g| (g.start, g.end, g.x, g.baseline));
        assert!(
            expected.eq(replay
                .glyphs()
                .iter()
                .map(|g| (g.start, g.end, g.x, g.baseline)))
        );
    }
    let descending = layout("long-descending");
    assert!(
        descending
            .pages()
            .windows(2)
            .any(|p| p[1].start < p[0].start)
    );
    for g in descending.glyphs() {
        assert_eq!(descending.page_at(g.start), Some(g.page));
    }
}

#[test]
fn table_resolves_insets_before_avoiding_floats() {
    for (case, x, y, width) in [
        ("bfc-percent", 100.0, 20.0, 104.0),
        ("bfc-later-short", 100.0, 20.0, 100.0),
        ("bfc-later-long", 20.0, 192.5, 100.0),
        ("bfc-later-auto", 170.0, 20.0, 50.0),
    ] {
        let page = layout(case);
        let b = page
            .boxes()
            .iter()
            .find(|b| b.kind == exreader_reflow::BoxKind::Block)
            .expect("table");
        assert_eq!((b.x, b.y, b.width), (x, y, width), "{case}");
    }
    let cell = layout("cell-baseline");
    assert!((cell.glyphs()[1].baseline - cell.boxes()[0].y - 60.0).abs() < 0.01);
}
