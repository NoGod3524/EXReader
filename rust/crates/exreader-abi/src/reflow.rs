// SPDX-License-Identifier: MIT
//! DOCX models and their incremental layout share the public pager cache.
use crate::{
    layout::{configuration, font_arc},
    pager::{PagerHandle, borrow_pager, borrow_pager_mut},
    raw::*,
    support::*,
};
use exreader_reflow::reflow::{EditPager, EditViewAnchor};
use std::cell::RefCell;

fn anchor(v: EditViewAnchor) -> exr_edit_view_anchor {
    exr_edit_view_anchor {
        page_index: v.page_index,
        byte_offset: v.byte_offset,
        page_offset: v.page_offset,
        revision: v.revision,
        block_id: v.block_id,
    }
}
const _: crate::contracts::exr_edit_pager_create = exr_edit_pager_create;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_pager_create(
    doc: *mut exr_edit_doc,
    font: *mut exr_font,
    config: *const exr_layout_config,
    out: *mut *mut exr_pager,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let model = &get(doc)?.model;
            let (cfg, control) = configuration(config)?;
            let face = font_arc(font)?;
            let pager = controlled(&raw const control, |c| {
                EditPager::create_with_control(model, face, &cfg, c)
            })?;
            *slot = give(RefCell::new(PagerHandle::from_edit(pager, font, control)));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_layout_after = exr_edit_layout_after;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_layout_after(
    doc: *mut exr_edit_doc,
    pager: *mut exr_pager,
    changed_block_id: exr_edit_id,
    pages_repaginated: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(pages_repaginated)?;
            let model = &get(doc)?.model;
            let mut handle = borrow_pager_mut(pager)?;
            let control = handle.control;
            let engine = handle.edit_mut()?;
            let old_count = engine.page_count();
            *slot = controlled(&raw const control, |c| {
                engine.layout_after_with_control(model, changed_block_id, c)
            })?;
            handle.refresh_edit(old_count);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_reflow_statistics = exr_edit_reflow_statistics;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_reflow_statistics(
    pager: *const exr_pager,
) -> exr_edit_reflow_stats {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value(exr_edit_reflow_stats::default(), || {
            let s = borrow_pager(pager)?.edit()?.reflow_statistics();
            let d = s.dirty;
            Ok(exr_edit_reflow_stats {
                revision: s.revision,
                page_count: s.page_count,
                pages_repaginated: s.pages_repaginated,
                pages_reused: s.pages_reused,
                cache_invalidated: s.cache_invalidated,
                dirty: exr_edit_dirty_range {
                    first_block_id: d.first_block_id,
                    last_block_id: d.last_block_id,
                    old_first: d.old_first,
                    old_end: d.old_end,
                    new_first: d.new_first,
                    new_end: d.new_end,
                    first_page: d.first_page,
                    end_page: d.end_page,
                },
            })
        })
    }
}

const _: crate::contracts::exr_edit_anchor_capture = exr_edit_anchor_capture;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_anchor_capture(
    pager: *const exr_pager,
    page_index: usize,
    block_id: exr_edit_id,
    byte_offset: usize,
    out: *mut exr_edit_view_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            *slot = anchor(borrow_pager(pager)?.edit()?.anchor_capture(
                page_index,
                block_id,
                byte_offset,
            )?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_anchor_restore = exr_edit_anchor_restore;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_anchor_restore(
    pager: *const exr_pager,
    before: *const exr_edit_view_anchor,
    out: *mut exr_edit_view_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let v = *input(before)?;
            let slot = output(out)?;
            let saved = EditViewAnchor {
                page_index: v.page_index,
                byte_offset: v.byte_offset,
                page_offset: v.page_offset,
                revision: v.revision,
                block_id: v.block_id,
            };
            *slot = anchor(borrow_pager(pager)?.edit()?.anchor_restore(&saved)?);
            Ok(())
        })
    }
}
