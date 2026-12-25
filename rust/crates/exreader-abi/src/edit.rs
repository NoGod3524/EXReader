// SPDX-License-Identifier: MIT
//! Lossless DOCX editing. Mutable handles and all their views are serialized
//! by the host. Model snapshots pin any immutable payloads used by the SDK.

use crate::{raw::*, support::*};
use exreader_core::error::{Error, Limits, Result};
use exreader_formats::docx_edit::*;
use std::{
    ffi::{c_char, c_uint, c_void},
    ptr::{null, null_mut},
    sync::Arc,
};

#[path = "edit_input.rs"]
mod seed;
#[path = "edit_views.rs"]
mod views;

pub(crate) struct Editor {
    pub(crate) model: EditDocument,
    views: views::Views,
    active: *mut exr_edit_tx,
    // Invalid C inputs can fail before the Rust model sees a command.
    // Preserve that first error through subsequent commands and commit.
    fault: Option<Error>,
}

pub(crate) struct Transaction {
    doc: *mut exr_edit_doc,
    token: EditTx,
}

impl Handle for exr_edit_doc {
    type Data = Editor;
}
impl Handle for exr_edit_tx {
    type Data = Transaction;
}

impl Editor {
    fn publish(model: EditDocument) -> *mut exr_edit_doc {
        give(Self {
            model,
            views: views::Views::default(),
            active: null_mut(),
            fault: None,
        })
    }

    fn change(
        &mut self,
        package: bool,
        op: impl FnOnce(&mut EditDocument) -> Result<()>,
    ) -> Result<()> {
        if let Some(e) = &self.fault {
            return Err(e.clone());
        }
        let result = op(&mut self.model);
        if let Err(e) = &result {
            if !self.active.is_null() {
                self.fault = Some(e.clone());
            }
        } else {
            self.views.refresh(package);
        }
        result
    }
    fn history(&mut self, redo: bool) -> Result<()> {
        if redo {
            self.model.redo()?;
        } else {
            self.model.undo()?;
        }
        self.views.refresh(true);
        Ok(())
    }
}

unsafe fn finish(tx: *mut exr_edit_tx, commit: bool) -> Result<()> {
    // SAFETY: take removes the registered transaction exactly once. An active
    // transaction pins its owning handle until doc_free consumes both.
    let transaction =
        unsafe { take(tx) }.ok_or_else(|| Error::argument("Invalid editing transaction"))?;
    // SAFETY: the owner was recorded by begin, and calls are serialized.
    let editor = unsafe { get_mut(transaction.doc) }?;
    if editor.active != tx {
        return Err(Error::argument("Inactive editing transaction"));
    }
    editor.active = null_mut();
    let fault = editor.fault.take();
    if commit && fault.is_none() {
        let result = editor.model.commit(transaction.token);
        editor.views.refresh(result.is_err());
        return result;
    }
    editor.model.rollback(transaction.token)?;
    editor.views.refresh(true);
    if commit && let Some(e) = fault {
        return Err(e);
    }
    Ok(())
}

const _: crate::contracts::exr_edit_defaults = exr_edit_defaults;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_defaults() -> exr_edit_options {
    exr_edit_options {
        undo_depth: EditOptions::default().undo_depth,
    }
}

const _: crate::contracts::exr_edit_doc_create = exr_edit_doc_create;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_doc_create(
    sections: *const exr_edit_section,
    section_count: usize,
    blocks: *const exr_edit_block,
    block_count: usize,
    parts: *const exr_edit_part,
    part_count: usize,
    options: *const exr_edit_options,
    out: *mut *mut exr_edit_doc,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            let slot = output(out)?;
            let model = seed::Seed::new().create(
                (sections, section_count),
                (blocks, block_count),
                (parts, part_count),
                seed::read_options(options)?,
            )?;
            *slot = Editor::publish(model);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_doc_free = exr_edit_doc_free;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_doc_free(doc: *mut exr_edit_doc) {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value((), || {
            if let Some(editor) = take(doc) {
                drop(take(editor.active));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_docx_read = exr_edit_docx_read;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_docx_read(
    data: *const c_void,
    size: usize,
    options: *const exr_edit_options,
    out: *mut *mut exr_edit_doc,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            *slot = Editor::publish(EditDocument::read_docx(
                bytes(data, size)?,
                seed::read_options(options)?,
            )?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_docx_open = exr_edit_docx_open;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_docx_open(
    path: *const c_char,
    options: *const exr_edit_options,
    out: *mut *mut exr_edit_doc,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            *slot = Editor::publish(EditDocument::open_docx(
                string(path)?,
                seed::read_options(options)?,
            )?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_docx_write = exr_edit_docx_write;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_docx_write(
    doc: *const exr_edit_doc,
    data: *mut *mut c_void,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(error, || {
            let (dst, len) = pair(data, size)?;
            let data = get(doc)?.model.write_docx()?;
            *len = data.len();
            *dst = owned_slice(data).cast();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_begin = exr_edit_begin;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_begin(doc: *mut exr_edit_doc) -> *mut exr_edit_tx {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(null_mut(), || {
            let editor = get_mut(doc)?;
            let token = editor.model.begin()?;
            editor.active = give(Transaction { doc, token });
            Ok(editor.active)
        })
    }
}

const _: crate::contracts::exr_edit_commit = exr_edit_commit;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_commit(tx: *mut exr_edit_tx) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe { status(null_mut(), || finish(tx, true)) }
}

const _: crate::contracts::exr_edit_rollback = exr_edit_rollback;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_rollback(tx: *mut exr_edit_tx) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe { status(null_mut(), || finish(tx, false)) }
}

const _: crate::contracts::exr_edit_undo = exr_edit_undo;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_undo(doc: *mut exr_edit_doc) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe { status(null_mut(), || get_mut(doc)?.history(false)) }
}

const _: crate::contracts::exr_edit_redo = exr_edit_redo;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_redo(doc: *mut exr_edit_doc) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe { status(null_mut(), || get_mut(doc)?.history(true)) }
}

const _: crate::contracts::exr_edit_block_count = exr_edit_block_count;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_block_count(doc: *const exr_edit_doc) -> usize {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe { value(0, || Ok(get(doc)?.model.block_count())) }
}

const _: crate::contracts::exr_edit_block_at = exr_edit_block_at;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_block_at(
    doc: *const exr_edit_doc,
    index: usize,
) -> *const exr_edit_block {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(null(), || {
            let e = get(doc)?;
            Ok(e.views.at(&e.model, index))
        })
    }
}

const _: crate::contracts::exr_edit_find_block = exr_edit_find_block;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_find_block(
    doc: *const exr_edit_doc,
    id: exr_edit_id,
) -> *const exr_edit_block {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(null(), || {
            let e = get(doc)?;
            Ok(e.views.find(&e.model, id))
        })
    }
}

const _: crate::contracts::exr_edit_footnote_count = exr_edit_footnote_count;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_footnote_count(doc: *const exr_edit_doc) -> usize {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe { value(0, || Ok(get(doc)?.model.footnote_count())) }
}

const _: crate::contracts::exr_edit_footnote_at = exr_edit_footnote_at;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_footnote_at(
    doc: *const exr_edit_doc,
    index: usize,
    out: *mut exr_edit_footnote,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            let slot = output(out)?;
            let editor = get(doc)?;
            *slot = editor.views.note(&editor.model, index)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_header_footer_text = exr_edit_header_footer_text;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_header_footer_text(
    doc: *const exr_edit_doc,
    section: exr_edit_id,
    footer: c_uint,
    variant: c_uint,
    text: *mut *mut c_char,
    size: *mut usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            let (dst, len) = pair(text, size)?;
            let s = get(doc)?.model.header_footer_text(
                section,
                seed::flag(footer)?,
                variant as usize,
            )?;
            *len = s.len();
            *dst = owned_string(&s);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_header_footer_flags = exr_edit_header_footer_flags;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_header_footer_flags(
    doc: *const exr_edit_doc,
    section: exr_edit_id,
    first: *mut c_uint,
    even: *mut c_uint,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            let (first, even) = (output(first), output(even));
            let (first, even) = (first?, even?);
            let (f, e) = get(doc)?.model.header_footer_flags(section)?;
            *first = f.into();
            *even = e.into();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_image_position = exr_edit_image_position;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_image_position(
    doc: *const exr_edit_doc,
    block: *const exr_edit_block,
    paragraph_id: *mut exr_edit_id,
    run_index: *mut usize,
    byte_offset: *mut usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            let (id, run, byte) = (output(paragraph_id), output(run_index), output(byte_offset));
            let (id, run, byte) = (id?, run?, byte?);
            let editor = get(doc)?;
            (*id, *run, *byte) = editor.views.position(&editor.model, block)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_edit_memory_bytes = exr_edit_memory_bytes;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_memory_bytes(doc: *const exr_edit_doc) -> usize {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(0, || {
            let editor = get(doc)?;
            Ok(
                editor.model.memory_bytes() + size_of::<Editor>() - size_of::<EditDocument>()
                    + editor.views.size()
                    + usize::from(!editor.active.is_null()) * size_of::<Transaction>(),
            )
        })
    }
}

const _: crate::contracts::exr_edit_table_cell_block_count = exr_edit_table_cell_block_count;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_cell_block_count(
    doc: *const exr_edit_doc,
    table: exr_edit_id,
    row: usize,
    column: usize,
) -> usize {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(0, || {
            Ok(get(doc)?.model.table_cell_block_count(table, row, column))
        })
    }
}

const _: crate::contracts::exr_edit_sections = exr_edit_sections;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_sections(
    doc: *const exr_edit_doc,
    count: *mut usize,
) -> *const exr_edit_section {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(null(), || {
            set(count, 0);
            let e = get(doc)?;
            let items = e.views.sections(&e.model);
            set(count, items.len());
            Ok(array_ptr(items))
        })
    }
}

const _: crate::contracts::exr_edit_parts = exr_edit_parts;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_parts(
    doc: *const exr_edit_doc,
    count: *mut usize,
) -> *const exr_edit_part {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(null(), || {
            set(count, 0);
            let e = get(doc)?;
            let items = e.views.parts(&e.model);
            set(count, items.len());
            Ok(array_ptr(items))
        })
    }
}

const _: crate::contracts::exr_edit_table_cell_paragraph = exr_edit_table_cell_paragraph;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_cell_paragraph(
    doc: *const exr_edit_doc,
    table: exr_edit_id,
    row: usize,
    column: usize,
    index: usize,
) -> *const exr_edit_block {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(null(), || {
            let e = get(doc)?;
            Ok(e.model
                .table_cell_paragraph(table, row, column, index)
                .map_or(null(), |b| e.views.find(&e.model, b.id)))
        })
    }
}

const _: crate::contracts::exr_edit_table_cell_block_at = exr_edit_table_cell_block_at;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_cell_block_at(
    doc: *const exr_edit_doc,
    table: exr_edit_id,
    row: usize,
    column: usize,
    index: usize,
) -> *const exr_edit_block {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        value(null(), || {
            let e = get(doc)?;
            Ok(e.model
                .table_cell_block_at(table, row, column, index)
                .map_or(null(), |b| e.views.find(&e.model, b.id)))
        })
    }
}

const _: crate::contracts::exr_edit_delete_block = exr_edit_delete_block;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_delete_block(
    doc: *mut exr_edit_doc,
    block_id: exr_edit_id,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| m.delete_block(block_id))
        })
    }
}

const _: crate::contracts::exr_edit_delete_image = exr_edit_delete_image;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_delete_image(
    doc: *mut exr_edit_doc,
    image_id: exr_edit_id,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| m.delete_image(image_id))
        })
    }
}

const _: crate::contracts::exr_edit_delete_table = exr_edit_delete_table;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_delete_table(
    doc: *mut exr_edit_doc,
    table_id: exr_edit_id,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| m.delete_table(table_id))
        })
    }
}

const _: crate::contracts::exr_edit_footnote_delete = exr_edit_footnote_delete;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_footnote_delete(
    doc: *mut exr_edit_doc,
    id: exr_edit_id,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| m.footnote_delete(id))
        })
    }
}

const _: crate::contracts::exr_edit_footnote_set_text = exr_edit_footnote_set_text;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_footnote_set_text(
    doc: *mut exr_edit_doc,
    id: exr_edit_id,
    text: *const c_char,
    text_size: usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.footnote_set_text(id, &seed::edit_text(text, text_size)?)
            })
        })
    }
}

const _: crate::contracts::exr_edit_set_header_footer_flags = exr_edit_set_header_footer_flags;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_set_header_footer_flags(
    doc: *mut exr_edit_doc,
    section: exr_edit_id,
    first: c_uint,
    even: c_uint,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(true, |m| {
                m.set_header_footer_flags(section, seed::flag(first)?, seed::flag(even)?)
            })
        })
    }
}

const _: crate::contracts::exr_edit_set_header_footer_text = exr_edit_set_header_footer_text;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_set_header_footer_text(
    doc: *mut exr_edit_doc,
    section: exr_edit_id,
    footer: c_uint,
    variant: c_uint,
    text: *const c_char,
    size: usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(true, |m| {
                m.set_header_footer_text(
                    section,
                    seed::flag(footer)?,
                    variant as usize,
                    &seed::edit_text(text, size)?,
                )
            })
        })
    }
}

const _: crate::contracts::exr_edit_set_paragraph_props = exr_edit_set_paragraph_props;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_set_paragraph_props(
    doc: *mut exr_edit_doc,
    block_id: exr_edit_id,
    props: *const exr_edit_para_props,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.set_paragraph_props(block_id, &seed::para_props(input(props)?)?)
            })
        })
    }
}

const _: crate::contracts::exr_edit_set_run_props = exr_edit_set_run_props;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_set_run_props(
    doc: *mut exr_edit_doc,
    block_id: exr_edit_id,
    run_index: usize,
    props: *const exr_edit_run_props,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.set_run_props(block_id, run_index, &seed::run_props(input(props)?)?)
            })
        })
    }
}

const _: crate::contracts::exr_edit_set_run_text = exr_edit_set_run_text;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_set_run_text(
    doc: *mut exr_edit_doc,
    block_id: exr_edit_id,
    run_index: usize,
    text: *const c_char,
    text_size: usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.set_run_text(block_id, run_index, &seed::edit_text(text, text_size)?)
            })
        })
    }
}

const _: crate::contracts::exr_edit_split_paragraph = exr_edit_split_paragraph;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_split_paragraph(
    doc: *mut exr_edit_doc,
    block_id: exr_edit_id,
    run_index: usize,
    byte_offset: usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.split_paragraph(block_id, run_index, byte_offset)
            })
        })
    }
}

const _: crate::contracts::exr_edit_table_delete_row = exr_edit_table_delete_row;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_delete_row(
    doc: *mut exr_edit_doc,
    table_id: exr_edit_id,
    row_index: usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| m.table_delete_row(table_id, row_index))
        })
    }
}

const _: crate::contracts::exr_edit_table_insert_row = exr_edit_table_insert_row;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_insert_row(
    doc: *mut exr_edit_doc,
    table_id: exr_edit_id,
    after_row_index: usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.table_insert_row(
                    table_id,
                    (after_row_index != usize::MAX).then_some(after_row_index),
                )
            })
        })
    }
}

const _: crate::contracts::exr_edit_table_set_borders = exr_edit_table_set_borders;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_set_borders(
    doc: *mut exr_edit_doc,
    table_id: exr_edit_id,
    spec: exr_edit_borders,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.table_set_borders(table_id, seed::borders(spec)?)
            })
        })
    }
}

const _: crate::contracts::exr_edit_table_set_width = exr_edit_table_set_width;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_set_width(
    doc: *mut exr_edit_doc,
    table_id: exr_edit_id,
    twips: i32,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| m.table_set_width(table_id, twips))
        })
    }
}

const _: crate::contracts::exr_edit_table_set_cell_text = exr_edit_table_set_cell_text;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_set_cell_text(
    doc: *mut exr_edit_doc,
    table_id: exr_edit_id,
    row: usize,
    col: usize,
    runs: *const exr_edit_run,
    count: usize,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.table_set_cell_text(table_id, row, col, &seed::Seed::new().runs(runs, count)?)
            })
        })
    }
}

const _: crate::contracts::exr_edit_table_set_column_width = exr_edit_table_set_column_width;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_table_set_column_width(
    doc: *mut exr_edit_doc,
    tx: *mut exr_edit_tx,
    table: exr_edit_id,
    column: usize,
    width_twips: i32,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.table_set_column_width(Some(&get(tx)?.token), table, column, width_twips)
            })
        })
    }
}

const _: crate::contracts::exr_edit_insert_run = exr_edit_insert_run;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_insert_run(
    doc: *mut exr_edit_doc,
    tx: *mut exr_edit_tx,
    paragraph: exr_edit_id,
    run_index: usize,
    text: *const c_char,
    text_size: usize,
    props: *const exr_edit_run_props,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            get_mut(doc)?.change(false, |m| {
                m.insert_run(
                    Some(&get(tx)?.token),
                    paragraph,
                    run_index,
                    &seed::edit_text(text, text_size)?,
                    if props.is_null() {
                        None
                    } else {
                        Some(seed::run_props(input(props)?)?)
                    }
                    .as_ref(),
                )
            })
        })
    }
}

const _: crate::contracts::exr_edit_insert_image = exr_edit_insert_image;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_insert_image(
    doc: *mut exr_edit_doc,
    after_id: exr_edit_id,
    bytes: *const c_void,
    size: usize,
    width_pt: f64,
    height_pt: f64,
    new_id: *mut exr_edit_id,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            let slot = output(new_id);
            get_mut(doc)?.change(false, |m| {
                let slot = slot?;
                *slot = m.insert_image(
                    after_id,
                    crate::support::bytes(bytes, size)?,
                    width_pt,
                    height_pt,
                )?;
                Ok(())
            })
        })
    }
}

const _: crate::contracts::exr_edit_insert_paragraph = exr_edit_insert_paragraph;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_insert_paragraph(
    doc: *mut exr_edit_doc,
    after_id: exr_edit_id,
    runs: *const exr_edit_run,
    count: usize,
    props: *const exr_edit_para_props,
    new_id: *mut exr_edit_id,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            let slot = output(new_id);
            get_mut(doc)?.change(false, |m| {
                let slot = slot?;
                *slot = m.insert_paragraph(
                    after_id,
                    &seed::Seed::new().runs(runs, count)?,
                    if props.is_null() {
                        None
                    } else {
                        Some(seed::para_props(input(props)?)?)
                    }
                    .as_ref(),
                )?;
                Ok(())
            })
        })
    }
}

const _: crate::contracts::exr_edit_footnote_insert = exr_edit_footnote_insert;
/// # Safety
/// Follow the pointer, ownership and view lifetime rules of `exr/edit.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_edit_footnote_insert(
    doc: *mut exr_edit_doc,
    paragraph_id: exr_edit_id,
    run_index: usize,
    byte_offset: usize,
    text: *const c_char,
    text_size: usize,
    new_id: *mut exr_edit_id,
) -> exr_status {
    // SAFETY: the SDK caller serializes handle access and supplies live
    // input ranges and disjoint writable output slots for this call.
    unsafe {
        status(null_mut(), || {
            let slot = output(new_id);
            get_mut(doc)?.change(false, |m| {
                let slot = slot?;
                *slot = m.footnote_insert(
                    paragraph_id,
                    run_index,
                    byte_offset,
                    &seed::edit_text(text, text_size)?,
                )?;
                Ok(())
            })
        })
    }
}
