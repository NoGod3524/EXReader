// SPDX-License-Identifier: MIT

//! Native reflow contract exercised through the full editable DOCX model.

use exreader_core::error::{Control, Stage, Status};
use exreader_formats::docx_edit::*;
use exreader_reflow::{
    EditPager, FontSet, GLYPH_BOLD, GLYPH_ITALIC, Glyph, Layout, LayoutConfig, LayoutOptions,
    render_page_color,
};
use std::path::Path;
use std::sync::Arc;

fn model(n: usize, revised: bool) -> EditDocument {
    let blocks: Vec<_> = (0..n)
        .map(|i| {
            let mark = if revised && i + 1 == n { '!' } else { '.' };
            paragraph(i as u64, &format!("Block {i:06} sample text{mark}"))
        })
        .collect();
    from_blocks(&blocks)
}

fn from_blocks(blocks: &[EditBlock]) -> EditDocument {
    EditDocument::create(&[], blocks, &[], None).unwrap()
}

fn paragraph(index: u64, s: &str) -> EditBlock {
    EditBlock {
        id: 1000 + index,
        runs: vec![EditRun {
            id: 100_000 + index,
            ..EditRun::text(s)
        }],
        ..Default::default()
    }
}

fn font() -> Arc<FontSet> {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts/primary.ttf");
    Arc::new(FontSet::open(file).unwrap())
}

fn config() -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width: 400.,
            height: 232.,
            margin: 16.,
            font_size: 16.,
            line_height: 1.25,
            paragraph_spacing: 0.,
        },
        ..Default::default()
    }
}

fn pager(doc: &EditDocument) -> EditPager {
    let mut p = EditPager::create(doc, Some(font()), &config()).unwrap();
    p.set_cache(64, 8 * 1024 * 1024).unwrap();
    p
}

fn insert(doc: &mut EditDocument, after: u64, text: &str) -> u64 {
    doc.insert_paragraph(after, &[EditRun::text(text)], None)
        .unwrap()
}

fn assert_same(x: &Layout, y: &Layout) {
    assert_eq!(x.pages(), y.pages());
    assert_eq!(x.glyphs(), y.glyphs());
    assert_eq!(x.lines(), y.lines());
    assert_eq!(x.blocks(), y.blocks());
}

fn compare(p: &EditPager, doc: &EditDocument) {
    let fresh = pager(doc);
    let count = fresh.page_count();
    assert_eq!(p.page_count(), count);
    for i in 0..count {
        let actual = p.get(i).unwrap();
        let expected = fresh.get(i).unwrap();
        assert_same(&actual, &expected);
        assert_same(&actual, &p.layout().slice_page(i).unwrap());
        if [0, count / 2, count - 1].contains(&i) {
            let image = render_page_color(&actual, None, 0).unwrap();
            let reference = render_page_color(&expected, None, 0).unwrap();
            assert_eq!(
                (image.stride, image.height),
                (reference.stride, reference.height)
            );
            assert_eq!(image.pixels, reference.pixels);
        }
    }
}

fn address(p: &mut EditPager, index: usize) -> (*const Layout, *const Glyph) {
    let page = p.get_cached(index).unwrap();
    (std::ptr::from_ref(page), page.glyphs().as_ptr())
}

#[test]
fn basic() {
    let doc = model(1000, false);
    let mut p = pager(&doc);
    assert_eq!(p.page_count(), 100);
    let first = address(&mut p, 0);
    let _ = address(&mut p, 99);
    let a = p.anchor_capture(50, 1500, 6).unwrap();
    assert_eq!(a.page_offset, 6);
    let revised = model(1000, true);
    assert_eq!(p.layout_after(&revised, 1999).unwrap(), 1);
    let stats = p.reflow_statistics();
    assert_eq!(
        (
            stats.dirty.first_page,
            stats.dirty.end_page,
            stats.cache_invalidated
        ),
        (99, 100, 1)
    );
    assert_eq!(
        (stats.dirty.first_block_id, stats.dirty.last_block_id),
        (1999, 1999)
    );
    assert_eq!(p.work_statistics().paragraphs_shaped, 1);
    assert_eq!(p.work_statistics().rows_placed, 10);
    assert_eq!(address(&mut p, 0), first);
    assert_eq!(p.cache_stats().hits, 1);
    let b = p.anchor_restore(&a).unwrap();
    assert_eq!((b.page_index, b.byte_offset), (50, 6));
    eprintln!("tail update {:?} {:?}", stats, p.work_statistics());
    compare(&p, &revised);
    assert_eq!(p.layout_after(&revised, 0).unwrap(), 0);
    assert_eq!(p.reflow_statistics().revision, stats.revision);
    assert_eq!(
        p.reflow_statistics().dirty,
        exreader_reflow::EditDirtyRange::default()
    );
    assert_eq!(p.work_statistics().paragraphs_shaped, 0);
}

#[test]
fn insertions() {
    for (after, expected) in [(0, 101), (1499, 51), (1999, 5)] {
        let mut doc = model(1000, false);
        let mut p = pager(&doc);
        let a = p.anchor_capture(50, 1500, 6).unwrap();
        if after == 1999 {
            let tx = doc.begin().unwrap();
            let mut id = after;
            for _ in 0..50 {
                id = insert(&mut doc, id, "AI appended paragraph.");
            }
            doc.commit(tx).unwrap();
        } else {
            insert(&mut doc, after, "An inserted paragraph.");
        }
        assert_eq!(p.layout_after(&doc, 0).unwrap(), expected);
        assert_eq!(p.page_count(), if after == 1999 { 105 } else { 101 });
        assert_eq!(
            p.work_statistics().paragraphs_shaped,
            if after == 1999 { 50 } else { 1 }
        );
        let b = p.anchor_restore(&a).unwrap();
        assert_eq!((b.block_id, b.byte_offset), (1500, 6));
        compare(&p, &doc);
    }
}

fn page_before(doc: &mut EditDocument, id: u64) {
    doc.set_paragraph_props(
        id,
        &EditParaProps {
            present: EDIT_PAGE_BEFORE,
            page_break_before: true,
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn convergence() {
    let mut doc = model(100, false);
    let mut p = pager(&doc);
    page_before(&mut doc, 1050);
    p.layout_after(&doc, 1050).unwrap();
    let old = address(&mut p, 8);
    let a = p.anchor_capture(8, 1080, 8).unwrap();
    let offset = p.get(8).unwrap().glyphs()[0].start;
    insert(&mut doc, 1004, "A new paragraph.");
    assert_eq!(p.layout_after(&doc, 0).unwrap(), 6);
    assert_eq!(p.reflow_statistics().pages_reused, 5);
    assert_eq!(p.work_statistics().suffix_pages, 5);
    assert_eq!(p.work_statistics().rows_placed, 51);
    assert_eq!(address(&mut p, 9), old);
    assert_eq!(p.get(9).unwrap().glyphs()[0].start, offset + 17);
    let b = p.anchor_restore(&a).unwrap();
    assert_eq!((b.page_index, b.byte_offset, b.page_offset), (9, 8, 8));
    compare(&p, &doc);
    doc.undo().unwrap();
    let old = address(&mut p, 9);
    p.layout_after(&doc, 0).unwrap();
    assert_eq!(address(&mut p, 8), old);
    compare(&p, &doc);
}

#[test]
fn history() {
    let mut doc = model(100, false);
    let mut p = pager(&doc);
    let id = insert(&mut doc, 1040, "Undo text.");
    for op in 0..4 {
        match op {
            0 => {}
            1 => doc.undo().unwrap(),
            2 => doc.redo().unwrap(),
            _ => doc.delete_block(id).unwrap(),
        }
        p.layout_after(&doc, id).unwrap();
        compare(&p, &doc);
    }
    let tx = doc.begin().unwrap();
    insert(&mut doc, 0, "Rolled back.");
    doc.rollback(tx).unwrap();
    assert_eq!(p.layout_after(&doc, 0).unwrap(), 0);
}

#[test]
fn anchors() {
    let mut doc = model(100, false);
    let mut p = pager(&doc);
    let a = p.anchor_capture(5, 1050, 12).unwrap();
    doc.split_paragraph(1050, 0, 6).unwrap();
    p.layout_after(&doc, 1050).unwrap();
    let b = p.anchor_restore(&a).unwrap();
    assert_ne!(b.block_id, a.block_id);
    assert_eq!(b.byte_offset, 6);
    doc.delete_block(b.block_id).unwrap();
    p.layout_after(&doc, b.block_id).unwrap();
    let c = p.anchor_restore(&b).unwrap();
    assert_eq!((c.block_id, c.byte_offset), (1051, 0));
    compare(&p, &doc);
}

#[test]
fn failures() {
    let mut doc = model(100, false);
    let mut p = pager(&doc);
    let stats = p.reflow_statistics();
    let old = address(&mut p, 0);
    insert(&mut doc, 0, "Cancel me.");
    let stop = std::cell::Cell::new(false);
    let cancel = || stop.get();
    let progress = |stage, done, _| {
        if stage == Stage::Layout && done == 33 {
            stop.set(true);
        }
    };
    let control = Control {
        cancelled: Some(&cancel),
        progress: Some(&progress),
    };
    assert_eq!(
        p.layout_after_with_control(&doc, 0, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert_eq!(p.reflow_statistics(), stats);
    assert_eq!(
        std::ptr::from_ref(p.get_cached_with_control(0, Some(&control)).unwrap()),
        old.0
    );
    stop.set(false);
    p.layout_after(&doc, 0).unwrap();
    compare(&p, &doc);
    p.set_cache(1, 1).unwrap();
    assert_eq!(p.get(0).unwrap_err().status, Status::Limit);
    assert_eq!(p.cached_bytes(), 0);
    p.set_cache(2, 1024 * 1024).unwrap();
    p.get_cached(0).unwrap();
    assert_eq!(p.cached_bytes(), p.get_cached(0).unwrap().memory_size());
}

#[test]
fn formatting() {
    let mut doc = model(100, false);
    let mut p = pager(&doc);
    doc.set_run_props(
        1049,
        0,
        &EditRunProps {
            present: EDIT_BOLD | EDIT_SIZE | EDIT_COLOR,
            bold: true,
            size_half_points: 30,
            color_rgb: 0x0033_6699,
            ..Default::default()
        },
    )
    .unwrap();
    doc.set_paragraph_props(
        1048,
        &EditParaProps {
            present: EDIT_ALIGN | EDIT_INDENT | EDIT_SPACING,
            alignment: EditAlignment::Right,
            indent_left: 120,
            indent_right: 240,
            indent_first_line: 90,
            space_after: 100,
            ..Default::default()
        },
    )
    .unwrap();
    p.layout_after(&doc, 1049).unwrap();
    assert_eq!(p.reflow_statistics().dirty.old_first, 48);
    assert_eq!(p.work_statistics().paragraphs_shaped, 2);
    let glyph = p.layout().glyphs().iter().find(|g| g.node == 1049).unwrap();
    assert_eq!(glyph.color, 0x3366_99ff);
    assert_eq!(glyph.flags & GLYPH_BOLD, GLYPH_BOLD);
    assert!((glyph.size - 20.).abs() < 0.001);
    assert!(
        p.layout()
            .glyphs()
            .iter()
            .find(|g| g.node == 1048)
            .unwrap()
            .x
            > 30.
    );
    compare(&p, &doc);
}

#[test]
fn unicode() {
    let mut doc = model(30, false);
    let id = insert(&mut doc, 1009, "A中文 text");
    let mut p = pager(&doc);
    for (page, byte) in [(1, 2), (1, 100), (0, 4), (100, 4)] {
        assert_eq!(
            p.anchor_capture(page, id, byte).unwrap_err().status,
            Status::Argument
        );
    }
    let a = p.anchor_capture(1, id, 4).unwrap();
    insert(&mut doc, 0, "Before UTF8.");
    p.layout_after(&doc, 0).unwrap();
    let b = p.anchor_restore(&a).unwrap();
    assert_eq!((b.block_id, b.byte_offset), (id, 4));
    compare(&p, &doc);
}

#[test]
fn long_paragraph() {
    let text = "AAAA ".repeat(8000);
    let doc = from_blocks(&[paragraph(0, &format!("{text}."))]);
    let revised = from_blocks(&[paragraph(0, &format!("{text}!"))]);
    let mut p = pager(&doc);
    let pages = p.page_count();
    assert!(pages > 50);
    let before = address(&mut p, pages - 2);
    let last = p.get(pages - 1).unwrap();
    let a = p
        .anchor_capture(pages - 1, 1000, last.pages()[0].start + 1)
        .unwrap();
    assert_eq!(a.page_offset, 1);
    assert_eq!(p.layout_after(&revised, 1000).unwrap(), 1);
    assert_eq!(p.reflow_statistics().dirty.first_page, pages - 1);
    assert_eq!(p.work_statistics().prefix_pages, pages - 1);
    assert!(p.work_statistics().rows_placed <= 10);
    assert_eq!(address(&mut p, pages - 2), before);
    eprintln!(
        "long update {:?} {:?}",
        p.reflow_statistics(),
        p.work_statistics()
    );
    compare(&p, &revised);
}

#[test]
fn revision() {
    let doc = from_blocks(&[paragraph(0, "prefix original target suffix")]);
    let mut p = pager(&doc);
    let a = p.anchor_capture(0, 1000, 16).unwrap();
    let mut revised = from_blocks(&[paragraph(0, "prefix INSERT original target suffix")]);
    p.layout_after(&revised, 1000).unwrap();
    let b = p.anchor_restore(&a).unwrap();
    assert_eq!((b.block_id, b.byte_offset), (1000, 23));
    assert!(revised.block_at(0).unwrap().runs[0].text[b.byte_offset..].starts_with("target"));
    insert(&mut revised, 0, "another revision");
    p.layout_after(&revised, 0).unwrap();
    assert_eq!(p.anchor_restore(&a).unwrap_err().status, Status::Argument);
}

#[test]
fn empty() {
    let mut doc = from_blocks(&[]);
    let mut p = pager(&doc);
    assert_eq!(p.page_count(), 1);
    assert_eq!(p.get(0).unwrap().glyphs(), &[]);
    let id = insert(&mut doc, 0, "");
    assert_eq!(p.layout_after(&doc, id).unwrap(), 1);
    compare(&p, &doc);
    let a = p.anchor_capture(0, id, 0).unwrap();
    doc.delete_block(id).unwrap();
    assert_eq!(p.layout_after(&doc, id).unwrap(), 1);
    assert_eq!(p.anchor_restore(&a).unwrap_err().status, Status::Argument);
    compare(&p, &doc);
}

#[test]
fn disjoint() {
    let mut doc = model(100, false);
    let mut p = pager(&doc);
    page_before(&mut doc, 1050);
    p.layout_after(&doc, 0).unwrap();
    let tx = doc.begin().unwrap();
    insert(&mut doc, 1000, "first dirty island");
    doc.set_run_props(
        1090,
        0,
        &EditRunProps {
            present: EDIT_COLOR,
            color_rgb: 0x00ff_0000,
            ..Default::default()
        },
    )
    .unwrap();
    doc.commit(tx).unwrap();
    let n = p.layout_after(&doc, 1000).unwrap();
    assert_eq!(p.reflow_statistics().dirty.old_end, 91);
    assert!(n >= 10);
    assert_eq!(p.work_statistics().paragraphs_shaped, 2);
    compare(&p, &doc);
}

#[test]
fn decoded_model_preserves_run_bytes_and_stable_ids() {
    let mut block = paragraph(0, "  A ");
    block.runs.push(EditRun {
        id: 100_001,
        ..EditRun::text("中文  ")
    });
    let bytes = from_blocks(&[block]).write_docx().unwrap();
    let mut doc = EditDocument::read_docx(&bytes, None).unwrap();
    let mut p = pager(&doc);
    let id = doc.block_at(0).unwrap().id;
    let a = p.anchor_capture(0, id, 7).unwrap();
    assert_eq!(
        p.anchor_capture(0, id, 6).unwrap_err().status,
        Status::Argument
    );
    let page = p.get(0).unwrap();
    assert_eq!(page.pages()[0].start, 0);
    assert!(page.glyphs().iter().all(|g| g.node == id as usize));
    assert!(page.glyphs().iter().any(|g| g.start == 4 && g.end == 7));
    let tx = doc.begin().unwrap();
    let style = EditRunProps {
        present: EDIT_ITALIC | EDIT_COLOR,
        italic: true,
        color_rgb: 0xab_cdef,
        ..Default::default()
    };
    doc.insert_run(Some(&tx), id, 1, "test", Some(&style))
        .unwrap();
    doc.commit(tx).unwrap();
    p.layout_after(&doc, id).unwrap();
    assert_eq!(p.anchor_restore(&a).unwrap().byte_offset, 11);
    assert!(
        p.get(0)
            .unwrap()
            .glyphs()
            .iter()
            .any(|g| g.start == 4 && g.flags & GLYPH_ITALIC != 0 && g.color == 0xabcd_efff)
    );
    compare(&p, &doc);
}

#[test]
fn unsupported_updates_do_not_publish() {
    let original = model(3, false);
    let mut p = pager(&original);
    let first = address(&mut p, 0);
    let stats = p.reflow_statistics();
    let mut opaque_run = paragraph(0, "");
    opaque_run.runs[0] = EditRun::opaque(b"<w:drawing/>".to_vec());
    let mut numbered = paragraph(1, "Number");
    numbered.props = EditParaProps {
        present: EDIT_NUMBERING,
        numbering_id: 5,
        ..Default::default()
    };
    let mut keep = paragraph(2, "Keep");
    keep.props = EditParaProps {
        present: EDIT_KEEP_NEXT,
        keep_next: true,
        ..Default::default()
    };
    for block in [
        opaque_run,
        numbered,
        keep,
        EditBlock {
            id: 999,
            kind: EditBlockKind::OpaqueBlock,
            opaque_xml: b"<w:sdt/>".to_vec(),
            ..Default::default()
        },
        EditBlock {
            id: 998,
            kind: EditBlockKind::Table,
            opaque_xml: b"<w:tbl/>".to_vec(),
            ..Default::default()
        },
    ] {
        let doc = from_blocks(&[block]);
        assert_eq!(
            p.layout_after(&doc, 0).unwrap_err().status,
            Status::Unsupported
        );
        assert_eq!(stats, p.reflow_statistics());
        assert_eq!(address(&mut p, 0), first);
    }
    let css = LayoutConfig {
        user_css: Some("p {color: green}".to_owned()),
        ..config()
    };
    assert_eq!(
        EditPager::create(&original, None, &css).unwrap_err().status,
        Status::Unsupported
    );
}

#[test]
fn pagination_boundaries_and_right_affinity() {
    let mut doc = model(24, false);
    page_before(&mut doc, 1005);
    let mut p = pager(&doc);
    let a = p.anchor_capture(1, 1005, 0).unwrap();
    let tx = doc.begin().unwrap();
    doc.set_paragraph_props(1005, &EditParaProps::default())
        .unwrap();
    doc.set_run_text(1005, 0, "啊Block 000005 sample text.")
        .unwrap();
    doc.commit(tx).unwrap();
    p.layout_after(&doc, 1005).unwrap();
    let b = p.anchor_restore(&a).unwrap();
    assert_eq!((b.page_index, b.byte_offset), (0, 3));
    compare(&p, &doc);
    let c = p.anchor_capture(0, 1005, 8).unwrap();
    doc.set_run_text(1005, 0, "啊新 sample text.").unwrap();
    p.layout_after(&doc, 1005).unwrap();
    assert_eq!(p.anchor_restore(&c).unwrap().byte_offset, 6);
    compare(&p, &doc);
    let last = p.anchor_capture(2, 1023, 12).unwrap();
    doc.delete_block(1023).unwrap();
    p.layout_after(&doc, 0).unwrap();
    let before = p.anchor_restore(&last).unwrap();
    assert_eq!((before.block_id, before.byte_offset), (1022, 25));
}

#[test]
fn explicit_breaks_spacing_kept_lines_and_empty_rows() {
    let mut blocks = vec![
        paragraph(0, "A"),
        EditBlock {
            id: 1001,
            kind: EditBlockKind::PageBreak,
            ..Default::default()
        },
        paragraph(2, ""),
    ];
    blocks.extend((3..11).map(|i| paragraph(i, "sample")));
    let mut kept = paragraph(11, &"abc ".repeat(25));
    kept.props = EditParaProps {
        present: EDIT_SPACING | EDIT_KEEP_LINES,
        keep_lines: true,
        line_rule: EditLineRule::Exact,
        line: 330,
        space_before: 30,
        space_after: 45,
        ..Default::default()
    };
    blocks.push(kept);
    let mut doc = from_blocks(&blocks);
    let mut p = pager(&doc);
    assert_eq!(p.page_count(), 3);
    assert_eq!(p.get(0).unwrap().lines().len(), 1);
    assert_eq!(p.get(1).unwrap().lines().len(), 8);
    assert_eq!(p.anchor_capture(1, 1002, 0).unwrap().page_offset, 0);
    let page = p.get(2).unwrap();
    assert!((page.lines()[0].y - 18.0).abs() < 0.001);
    assert!((page.lines()[0].height - 22.0).abs() < 0.001);
    doc.delete_block(1001).unwrap();
    p.layout_after(&doc, 1001).unwrap();
    compare(&p, &doc);
}

#[test]
#[ignore = "31-trial timing probe, run alone with --ignored --nocapture"]
fn single_key_timings() {
    use std::time::Instant;
    let font = font();
    for n in [1, 100, 200, 1000] {
        for index in [0, n / 2, n - 1] {
            let mut doc = model(n, false);
            let fresh = |doc: &EditDocument| {
                EditPager::create(doc, Some(Arc::clone(&font)), &config()).unwrap()
            };
            let mut p = fresh(&doc);
            let id = 1000 + index as u64;
            let mut inc = Vec::new();
            let mut full = Vec::new();
            let mut worst = 0.0_f64;
            for _ in 0..31 {
                let mut s = doc.block_at(index).unwrap().runs[0].text.clone();
                s.push('x');
                doc.set_run_text(id, 0, &s).unwrap();
                let t = Instant::now();
                p.layout_after(&doc, id).unwrap();
                let elapsed = t.elapsed().as_secs_f64();
                inc.push(elapsed);
                let t = Instant::now();
                let reference = fresh(&doc);
                let total = t.elapsed().as_secs_f64();
                full.push(total);
                worst = worst.max(elapsed / total);
                assert_eq!(p.page_count(), reference.page_count());
                assert_eq!(p.work_statistics().paragraphs_shaped, 1);
            }
            inc.sort_by(f64::total_cmp);
            full.sort_by(f64::total_cmp);
            eprintln!(
                "blocks {n} index {index} p50 ms {:.3} / {:.3}, ratio {:.2}%, max {:.2}%",
                inc[15] * 1000.,
                full[15] * 1000.,
                100. * inc[15] / full[15],
                100. * worst
            );
            if n >= 200 {
                assert!(inc[15] < 0.1 * full[15]);
            }
            compare(&p, &doc);
        }
    }
}

#[test]
fn edits_across_continuation_and_break_boundaries_match_every_fresh_page() {
    let mut blocks: Vec<_> = (0..31).map(|i| paragraph(i, "A中文 abc")).collect();
    blocks[12] = paragraph(12, &" שָׁלוֹם AB 中文  ".repeat(120));
    let mut doc = from_blocks(&blocks);
    let mut cfg = config();
    cfg.page.width = 180.;
    cfg.page.height = 112.;
    let mut p = EditPager::create(&doc, None, &cfg).unwrap();
    p.set_cache(64, 0).unwrap();
    for step in 0..64 {
        let idx = (step * 17 + 7) % doc.block_count();
        let block = doc.block_at(idx).unwrap();
        let id = block.id;
        match step % 8 {
            0 => page_before(&mut doc, id),
            1 => {
                insert(&mut doc, id, "");
            }
            2 => doc
                .set_run_text(id, 0, &"中 English".repeat(1 + step % 15))
                .unwrap(),
            3 => doc
                .set_paragraph_props(
                    id,
                    &EditParaProps {
                        present: EDIT_KEEP_LINES | EDIT_SPACING,
                        keep_lines: true,
                        space_before: 130,
                        space_after: 170,
                        ..Default::default()
                    },
                )
                .unwrap(),
            4 => {
                insert(&mut doc, id, "move text across a boundary");
            }
            5 => doc
                .set_run_props(
                    id,
                    0,
                    &EditRunProps {
                        present: EDIT_COLOR | EDIT_SIZE,
                        color_rgb: 0x0045_6789,
                        size_half_points: 40,
                        ..Default::default()
                    },
                )
                .unwrap(),
            6 => doc.delete_block(id).unwrap(),
            _ => doc
                .set_paragraph_props(id, &EditParaProps::default())
                .unwrap(),
        }
        p.layout_after(&doc, 0).unwrap();
        let fresh = EditPager::create(&doc, None, &cfg).unwrap();
        assert_eq!(p.page_count(), fresh.page_count(), "step {step}");
        for index in 0..p.page_count() {
            assert_same(&p.get(index).unwrap(), &fresh.get(index).unwrap());
        }
    }
}
