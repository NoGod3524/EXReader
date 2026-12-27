// SPDX-License-Identifier: MIT

//! Focused correctness and incremental-reflow invariant tests for `EditPager`.

use std::borrow::Cow;
use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;

use exreader_core::error::{Control, Stage, Status};
use exreader_formats::docx_edit::*;
use exreader_reflow::{
    EditDirtyRange, EditDoc, EditPager, EditSource, FontSet, Glyph, Layout, LayoutConfig,
    LayoutOptions,
};

struct RawSource {
    blocks: Vec<Arc<EditBlock>>,
}

impl EditSource for RawSource {
    fn edit_blocks(&self) -> Cow<'_, [Arc<EditBlock>]> {
        Cow::Borrowed(&self.blocks)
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

fn paragraph(id: u64, text: &str) -> EditBlock {
    EditBlock {
        id,
        runs: vec![EditRun {
            id: 100_000 + id,
            ..EditRun::text(text)
        }],
        ..Default::default()
    }
}

fn model(n: usize) -> EditDocument {
    let blocks: Vec<_> = (0..n)
        .map(|i| paragraph(1000 + i as u64, &format!("Block {i:06} sample text.")))
        .collect();
    EditDocument::create(&[], &blocks, &[], None).unwrap()
}

fn pager(doc: &impl EditSource, f: &Arc<FontSet>) -> EditPager {
    let mut p = EditPager::create(doc, Some(Arc::clone(f)), &config()).unwrap();
    p.set_cache(64, 8 * 1024 * 1024).unwrap();
    p
}

fn assert_layout_eq(a: &Layout, b: &Layout) {
    assert_eq!(a.pages(), b.pages());
    assert_eq!(a.lines(), b.lines());
    assert_eq!(a.glyphs(), b.glyphs());
    assert_eq!(a.blocks(), b.blocks());
}

fn assert_matches_fresh(p: &EditPager, doc: &impl EditSource, f: &Arc<FontSet>) {
    let fresh = pager(doc, f);
    assert_eq!(p.page_count(), fresh.page_count());
    for i in 0..fresh.page_count() {
        let actual = p.get(i).unwrap();
        let expected = fresh.get(i).unwrap();
        assert_layout_eq(&actual, &expected);
        assert_layout_eq(&actual, &p.layout().slice_page(i).unwrap());
    }
}

fn cached_ptr(p: &mut EditPager, page: usize) -> (*const Layout, *const Glyph) {
    let l = p.get_cached(page).unwrap();
    (std::ptr::from_ref(l), l.glyphs().as_ptr())
}

#[test]
fn in_place_single_block_grow_shrink_same_len_and_cache_rebasing() {
    let f = font();
    let mut doc = model(100);
    let mut p = pager(&doc, &f);
    assert_eq!(p.page_count(), 10);

    // Warm prefix (page 0), dirty (page 5), and suffix (page 8) cache entries.
    let p0 = cached_ptr(&mut p, 0);
    let _p5 = cached_ptr(&mut p, 5);
    let p8 = cached_ptr(&mut p, 8);
    let p8_start_before = p.get(8).unwrap().pages()[0].start;

    let a_before = p.anchor_capture(0, 1002, 5).unwrap();
    let a_edited = p.anchor_capture(5, 1050, 13).unwrap();
    let a_after = p.anchor_capture(8, 1083, 7).unwrap();

    // 1. Grow block 50 by 3 bytes (stays 1 line -> 1 page repaginated, suffix rebased).
    doc.set_run_text(1050, 0, "Block 000050 sample text...+")
        .unwrap();
    // Pass a deliberately wrong hint (1000) to confirm hints are never trusted blindly.
    assert_eq!(p.layout_after(&doc, 1000).unwrap(), 1);
    let s = p.reflow_statistics();
    assert_eq!((s.dirty.old_first, s.dirty.old_end), (50, 51));
    assert_eq!(
        (s.dirty.first_block_id, s.dirty.last_block_id),
        (1050, 1050)
    );
    assert_eq!(s.pages_repaginated, 1);
    assert_eq!(s.pages_reused, 9);
    assert_eq!(s.cache_invalidated, 1);
    assert_eq!(p.work_statistics().paragraphs_shaped, 1);
    assert_eq!(cached_ptr(&mut p, 0), p0);
    assert_eq!(cached_ptr(&mut p, 8), p8);
    assert_eq!(p.get(8).unwrap().pages()[0].start, p8_start_before + 3);

    // Verify anchor restoration for unchanged before, modified, and unchanged after.
    let r_before = p.anchor_restore(&a_before).unwrap();
    assert_eq!(
        (r_before.block_id, r_before.byte_offset, r_before.page_index),
        (1002, 5, 0)
    );
    let r_edited = p.anchor_restore(&a_edited).unwrap();
    assert_eq!(
        (r_edited.block_id, r_edited.byte_offset, r_edited.page_index),
        (1050, 13, 5)
    );
    let r_after = p.anchor_restore(&a_after).unwrap();
    assert_eq!(
        (r_after.block_id, r_after.byte_offset, r_after.page_index),
        (1083, 7, 8)
    );
    assert_matches_fresh(&p, &doc, &f);

    // 2. Same-length edit (delta == 0): suffix source offsets stay identical.
    let a_prev = p.anchor_capture(5, 1050, 6).unwrap();
    let p8_start = p.get(8).unwrap().pages()[0].start;
    doc.set_run_text(1050, 0, "Block 999950 sample text...+")
        .unwrap();
    assert_eq!(p.layout_after(&doc, 0).unwrap(), 1);
    assert_eq!(p.get(8).unwrap().pages()[0].start, p8_start);
    assert_eq!(p.anchor_restore(&a_prev).unwrap().byte_offset, 10);
    assert_matches_fresh(&p, &doc, &f);

    // 3. Shrink block 50 below original length and verify negative delta.
    doc.set_run_text(1050, 0, "Short").unwrap();
    assert_eq!(p.layout_after(&doc, 1050).unwrap(), 1);
    assert_eq!(p.get(8).unwrap().pages()[0].start, p8_start - 23);
    assert_matches_fresh(&p, &doc, &f);

    // 4. No-op reflow keeps revision, clears dirty, and preserves previous-revision anchors!
    let rev = p.reflow_statistics().revision;
    let prev_anchor = p.anchor_capture(5, 1050, 2).unwrap();
    doc.set_run_text(1050, 0, "Short!").unwrap();
    assert_eq!(p.layout_after(&doc, 1050).unwrap(), 1);
    assert_eq!(p.reflow_statistics().revision, rev + 1);
    assert_eq!(p.layout_after(&doc, 0).unwrap(), 0);
    assert_eq!(p.reflow_statistics().revision, rev + 1);
    assert_eq!(p.reflow_statistics().dirty, EditDirtyRange::default());
    // Anchor captured at `rev` must still restore after the no-op!
    assert_eq!(p.anchor_restore(&prev_anchor).unwrap().byte_offset, 2);
    // Invalid UTF-8 boundary or unknown ID on previous revision fails cleanly.
    let mut bad_id = prev_anchor;
    bad_id.block_id = 999_999;
    assert_eq!(
        p.anchor_restore(&bad_id).unwrap_err().status,
        Status::Argument
    );
    let mut bad_off = prev_anchor;
    bad_off.byte_offset = 999;
    assert_eq!(
        p.anchor_restore(&bad_off).unwrap_err().status,
        Status::Argument
    );
}

#[test]
fn in_place_multi_block_disjoint_transaction_and_anchors() {
    let f = font();
    let mut doc = model(100);
    let mut p = pager(&doc, &f);

    let a_pre = p.anchor_capture(0, 1001, 4).unwrap();
    let a_first = p.anchor_capture(1, 1012, 13).unwrap();
    let a_mid = p.anchor_capture(4, 1045, 6).unwrap();
    let a_last = p.anchor_capture(8, 1082, 13).unwrap();
    let a_post = p.anchor_capture(9, 1095, 5).unwrap();
    let p0 = cached_ptr(&mut p, 0);
    let p9 = cached_ptr(&mut p, 9);

    let tx = doc.begin().unwrap();
    // Grow block 12 by +7 bytes, shrink block 82 by -15 bytes (net -8 bytes).
    doc.set_run_text(1012, 0, "Block INSERT 000012 sample text.")
        .unwrap();
    doc.set_run_text(1082, 0, "000082 end").unwrap();
    doc.commit(tx).unwrap();

    // Wrong hint pointing at only one of the changed blocks.
    let repag = p.layout_after(&doc, 1012).unwrap();
    assert!(repag >= 1);
    let s = p.reflow_statistics();
    assert_eq!((s.dirty.old_first, s.dirty.old_end), (12, 83));
    assert_eq!(
        (s.dirty.first_block_id, s.dirty.last_block_id),
        (1012, 1082)
    );
    assert_eq!(p.work_statistics().paragraphs_shaped, 2);
    assert_eq!(cached_ptr(&mut p, 0), p0);
    assert_eq!(cached_ptr(&mut p, 9), p9);

    assert_eq!(p.anchor_restore(&a_pre).unwrap().byte_offset, 4);
    assert_eq!(p.anchor_restore(&a_first).unwrap().byte_offset, 20);
    assert_eq!(p.anchor_restore(&a_mid).unwrap().byte_offset, 6);
    assert_eq!(p.anchor_restore(&a_last).unwrap().byte_offset, 10);
    assert_eq!(p.anchor_restore(&a_post).unwrap().byte_offset, 5);
    assert_matches_fresh(&p, &doc, &f);

    // Undo restores exact prior layout via in-place path too.
    doc.undo().unwrap();
    p.layout_after(&doc, 0).unwrap();
    assert_eq!(p.work_statistics().paragraphs_shaped, 2);
    assert_matches_fresh(&p, &doc, &f);
}

#[test]
fn text_change_before_a_reorder_is_shaped_only_once() {
    // Layout only shapes text in fonts with layout tables.
    let path = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = path.join("../../../bindings/assets/NotoSans-Regular.ttf");
    let f = Arc::new(FontSet::open(path).unwrap());
    let doc = model(30);
    let mut p = pager(&doc, &f);
    let old_stats = p.reflow_statistics();
    let cached = cached_ptr(&mut p, 0);
    let mut next = RawSource {
        blocks: doc.snapshot_blocks().to_vec(),
    };
    next.blocks[1] = Arc::new(paragraph(1001, "Revised"));
    next.blocks.swap(24, 25);

    // Cancel after seeing the early edit. Do not publish any part of the
    // replacement or invalidate borrowed pages before the retry.
    let stop = Cell::new(false);
    let progress = |stage, done, _| {
        if stage == Stage::Layout && done == 2 {
            stop.set(true);
        }
    };
    let cancel = || stop.get();
    let control = Control {
        progress: Some(&progress),
        cancelled: Some(&cancel),
    };
    assert_eq!(
        p.layout_after_with_control(&next, 1001, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert_eq!(p.reflow_statistics(), old_stats);
    assert_eq!(cached_ptr(&mut p, 0), cached);

    // Count actual calls, including cache hits. Discarded speculative work
    // would not appear in the successful update's paragraph count.
    let requests = f.cache_stats().shaping_requests;
    p.layout_after_with_control(&next, 1001, Some(&Control::default()))
        .unwrap();
    assert_eq!(f.cache_stats().shaping_requests - requests, 1);
    assert_eq!(p.work_statistics().paragraphs_shaped, 1);
    let dirty = p.reflow_statistics().dirty;
    assert_eq!((dirty.old_first, dirty.old_end), (1, 26));
    assert_matches_fresh(&p, &next, &f);
}

#[test]
fn same_length_structural_changes_reject_invalid_ids_and_handle_reorders() {
    let f = font();
    let initial = RawSource {
        blocks: (0..20)
            .map(|i| Arc::new(paragraph(1000 + i as u64, &format!("Line {i:03}."))))
            .collect(),
    };
    let mut p = pager(&initial, &f);
    let rev0 = p.reflow_statistics().revision;
    let stats0 = p.reflow_statistics();
    let cached0 = cached_ptr(&mut p, 0);

    // 1. Same length, duplicate ID -> Argument error, full rollback.
    let mut dup = initial.blocks.clone();
    dup[10] = Arc::new(paragraph(1005, "Duplicate ID"));
    assert_eq!(
        p.layout_after(&RawSource { blocks: dup }, 0)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(p.reflow_statistics(), stats0);
    assert_eq!(cached_ptr(&mut p, 0), cached0);

    // 2. Same length, zero ID -> Argument error, full rollback.
    let mut zero = initial.blocks.clone();
    zero[19] = Arc::new(paragraph(0, "Zero ID"));
    assert_eq!(
        p.layout_after(&RawSource { blocks: zero }, 0)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(p.reflow_statistics(), stats0);

    // 3. Same length, swapped IDs with progress callback -> monotonic progress & exact match.
    let mut swapped = initial.blocks.clone();
    swapped.swap(3, 14);
    let last_done = Cell::new(0u64);
    let progress = |stage, done, _| {
        if stage == Stage::Layout {
            assert!(
                done >= last_done.get(),
                "non-monotonic progress: {done} < {}",
                last_done.get()
            );
            last_done.set(done);
        }
    };
    let control = Control {
        cancelled: None,
        progress: Some(&progress),
    };
    let swapped_src = RawSource { blocks: swapped };
    p.layout_after_with_control(&swapped_src, 0, Some(&control))
        .unwrap();
    assert_eq!(p.reflow_statistics().revision, rev0 + 1);
    // Swapping reuses all shapes via `by_id` without reshaping any paragraph!
    assert_eq!(p.work_statistics().paragraphs_shaped, 0);
    assert_matches_fresh(&p, &swapped_src, &f);

    // 4. Same length, one ID replaced by a brand-new ID (delete + insert).
    let mut replaced = swapped_src.blocks.clone();
    replaced[7] = Arc::new(paragraph(9000, "Fresh ID block."));
    let replaced_src = RawSource { blocks: replaced };
    let a = p.anchor_capture(0, swapped_src.blocks[7].id, 3).unwrap();
    p.layout_after(&replaced_src, 9000).unwrap();
    assert_eq!(p.work_statistics().paragraphs_shaped, 1);
    let restored = p.anchor_restore(&a).unwrap();
    // Deleted old ID falls forward to block 8.
    assert_eq!(restored.block_id, replaced_src.blocks[8].id);
    assert_eq!(restored.byte_offset, 0);
    assert_matches_fresh(&p, &replaced_src, &f);
}

#[test]
fn in_place_cancellation_and_unsupported_rollback_preserve_state() {
    let f = font();
    let mut doc = model(60);
    let mut p = pager(&doc, &f);
    let p0 = cached_ptr(&mut p, 0);
    let p5 = cached_ptr(&mut p, 5);
    let stats = p.reflow_statistics();
    let work = p.work_statistics();
    let a = p.anchor_capture(3, 1030, 6).unwrap();

    // Modify block 30 in place, then cancel during Layout progress at block 20.
    doc.set_run_text(1030, 0, "Modified block 30 text that should cancel.")
        .unwrap();
    let stop = Cell::new(false);
    let cancel = || stop.get();
    let progress = |stage, done, _| {
        if stage == Stage::Layout && done == 20 {
            stop.set(true);
        }
    };
    let control = Control {
        cancelled: Some(&cancel),
        progress: Some(&progress),
    };
    assert_eq!(
        p.layout_after_with_control(&doc, 1030, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert_eq!(p.reflow_statistics(), stats);
    assert_eq!(p.work_statistics(), work);
    assert_eq!(cached_ptr(&mut p, 0), p0);
    assert_eq!(cached_ptr(&mut p, 5), p5);
    assert_eq!(p.anchor_restore(&a).unwrap().byte_offset, 6);

    // Retry without cancellation succeeds cleanly.
    p.layout_after(&doc, 1030).unwrap();
    assert_matches_fresh(&p, &doc, &f);

    // Same-length unsupported change (keep_next) rolls back cleanly.
    let stats_ok = p.reflow_statistics();
    let mut bad = doc.snapshot_blocks().to_vec();
    let mut b10 = (*bad[10]).clone();
    b10.props = EditParaProps {
        present: EDIT_KEEP_NEXT,
        keep_next: true,
        ..Default::default()
    };
    bad[10] = Arc::new(b10);
    assert_eq!(
        p.layout_after(&RawSource { blocks: bad }, 1010)
            .unwrap_err()
            .status,
        Status::Unsupported
    );
    assert_eq!(p.reflow_statistics(), stats_ok);
    assert_matches_fresh(&p, &doc, &f);
}

#[test]
fn page_growth_shrink_and_zero_replaced_suffix_boundary() {
    let f = font();
    let mut doc = model(40);
    let mut p = pager(&doc, &f);
    assert_eq!(p.page_count(), 4);

    // 1. Grow a single paragraph in place so page count increases (4 -> 5), then shrink back (5 -> 4).
    let long = "Word ".repeat(80);
    doc.set_run_text(1010, 0, &long).unwrap();
    p.layout_after(&doc, 1010).unwrap();
    assert!(p.page_count() > 4);
    assert_matches_fresh(&p, &doc, &f);

    doc.set_run_text(1010, 0, "Block 000010 sample text.")
        .unwrap();
    p.layout_after(&doc, 1010).unwrap();
    assert_eq!(p.page_count(), 4);
    assert_matches_fresh(&p, &doc, &f);

    // 2. Insert a paragraph with explicit page_break_before at a page boundary (1020 is page 2 start),
    // and make it fill an entire page so the suffix resumes right at the old page 2 (`s.old_index == prefix_pages`)!
    doc.set_paragraph_props(
        1020,
        &EditParaProps {
            present: EDIT_PAGE_BEFORE,
            page_break_before: true,
            ..Default::default()
        },
    )
    .unwrap();
    p.layout_after(&doc, 1020).unwrap();
    let p2_before = cached_ptr(&mut p, 2);
    let p3_before = cached_ptr(&mut p, 3);
    let a_p2 = p.anchor_capture(2, 1020, 4).unwrap();

    // Insert a single block right before 1020 (after 1019) that starts on a new page (since page 1 is full)
    // and because 1020 has page_break_before, the inserted block occupies its own page and page 2 becomes page 3!
    let inserted = doc
        .insert_paragraph(1019, &[EditRun::text("Standalone inserted page.")], None)
        .unwrap();
    let repag = p.layout_after(&doc, inserted).unwrap();
    assert_eq!(repag, 1);
    assert_eq!(p.page_count(), 5);
    assert_eq!(p.work_statistics().prefix_pages, 2);
    assert_eq!(p.work_statistics().suffix_pages, 2);
    // Cached old page 2 and 3 moved in place to pages 3 and 4!
    assert_eq!(cached_ptr(&mut p, 3), p2_before);
    assert_eq!(cached_ptr(&mut p, 4), p3_before);
    let r = p.anchor_restore(&a_p2).unwrap();
    assert_eq!((r.page_index, r.block_id, r.byte_offset), (3, 1020, 4));
    assert_matches_fresh(&p, &doc, &f);
}

#[test]
fn edit_doc_source_fast_path_and_undo_redo() {
    let f = font();
    let paras: Vec<String> = (0..40)
        .map(|i| format!("EditDoc paragraph {i:03}."))
        .collect();
    let refs: Vec<&str> = paras.iter().map(String::as_str).collect();
    let mut doc = EditDoc::new("Test", &refs);
    let mut p = pager(&doc, &f);
    let id15 = doc.blocks()[15].id;
    let a = p.anchor_capture(1, id15, 8).unwrap();

    doc.update_block(id15, "EditDoc UPDATED paragraph 015.")
        .unwrap();
    assert_eq!(p.layout_after(&doc, id15).unwrap(), 1);
    assert_eq!(p.work_statistics().paragraphs_shaped, 1);
    assert_eq!(p.anchor_restore(&a).unwrap().byte_offset, 16);
    assert_matches_fresh(&p, &doc, &f);

    assert!(doc.undo());
    assert_eq!(p.layout_after(&doc, 0).unwrap(), 1);
    assert_matches_fresh(&p, &doc, &f);

    assert!(doc.redo());
    assert_eq!(p.layout_after(&doc, 0).unwrap(), 1);
    assert_matches_fresh(&p, &doc, &f);
}

#[test]
#[ignore = "diagnostic per-trial breakdown probe"]
fn diag_single_key_breakdown() {
    use std::time::Instant;
    let f = font();
    for with_fresh in [false, true] {
        eprintln!("=== with_fresh={with_fresh} ===");
        for n in [100, 200, 1000] {
            for index in [0, n / 2, n - 1] {
                let mut doc = model(n);
                let mut p = EditPager::create(&doc, Some(Arc::clone(&f)), &config()).unwrap();
                let id = 1000 + index as u64;
                let mut us_only = Vec::new();
                for _ in 0..31 {
                    let mut s = doc.block_at(index).unwrap().runs[0].text.clone();
                    s.push('x');
                    doc.set_run_text(id, 0, &s).unwrap();
                    let t0 = Instant::now();
                    let _ = p.layout_after(&doc, id).unwrap();
                    us_only.push(t0.elapsed().as_secs_f64() * 1e6);
                    if with_fresh {
                        let _fresh =
                            EditPager::create(&doc, Some(Arc::clone(&f)), &config()).unwrap();
                    }
                }
                us_only.sort_by(f64::total_cmp);
                eprintln!(
                    "n={n:4} idx={index:4}: p10={:5.1}us p50={:5.1}us p90={:5.1}us max={:5.1}us",
                    us_only[3], us_only[15], us_only[27], us_only[30]
                );
            }
        }
    }
}

#[test]
fn shared_cache_pages_are_copied_only_when_offsets_move() {
    let f = font();
    let mut doc = model(30);
    let mut p = pager(&doc, &f);
    p.get_cached(2).unwrap();
    let before = p.resident_pages().pop().unwrap().1;
    let original = before.pages()[0].start;
    doc.set_run_text(1001, 0, "Block 111111 sample text.")
        .unwrap();
    p.layout_after(&doc, 1029).unwrap();
    assert!(Arc::ptr_eq(&before, &p.resident_pages()[0].1));
    doc.set_run_text(1001, 0, "Block 111111 sample text.!")
        .unwrap();
    p.layout_after(&doc, 1029).unwrap();
    let shifted = p.resident_pages().pop().unwrap().1;
    assert_eq!(before.pages()[0].start, original);
    assert_eq!(shifted.pages()[0].start, original + 1);
    assert_matches_fresh(&p, &doc, &f);
}
