// SPDX-License-Identifier: MIT
//! C boundary tests. These use the exported functions and the wire records.

use exreader_abi::{raw::*, *};
use std::{
    ffi::CStr,
    ptr::{null, null_mut},
};

fn block(id: u64, runs: &[exr_edit_run]) -> exr_edit_block {
    exr_edit_block {
        id,
        runs: runs.as_ptr(),
        run_count: runs.len(),
        ..Default::default()
    }
}

#[test]
fn table_aliases_history_and_view_identity() {
    let text = c"alpha";
    let run = exr_edit_run {
        id: 30,
        text: text.as_ptr(),
        text_size: 5,
        ..Default::default()
    };
    let child = block(20, std::slice::from_ref(&run));
    let cell = exr_edit_cell {
        id: 12,
        blocks: &child,
        block_count: 1,
        ..Default::default()
    };
    let row = exr_edit_row {
        id: 11,
        cells: &cell,
        cell_count: 1,
        ..Default::default()
    };
    let table = exr_edit_table {
        rows: &row,
        row_count: 1,
        column_count: 1,
        width_twips: 2300,
        ..Default::default()
    };
    let seed = exr_edit_block {
        id: 10,
        kind: EXR_EDIT_TABLE,
        table: &table,
        ..Default::default()
    };
    let mut doc = null_mut();
    // SAFETY: seed arrays, strings and outputs are live for creation. Each
    // nested pointer is read from a checked, currently owned table view.
    unsafe {
        assert_eq!(
            exr_edit_doc_create(null(), 0, &seed, 1, null(), 0, null(), &mut doc),
            EXR_OK
        );
        let original = exr_edit_block_at(doc, 0);
        let wire = (*original).table;
        let nested = (*(*(*wire).rows).cells).blocks;
        assert_eq!(nested, exr_edit_find_block(doc, 20));
        assert_eq!(nested, exr_edit_table_cell_block_at(doc, 10, 0, 0, 0));
        assert_eq!(nested, exr_edit_table_cell_paragraph(doc, 10, 0, 0, 0));
        let mut id = 99;
        assert_eq!(
            exr_edit_insert_paragraph(doc, 0, (*nested).runs, 1, &(*nested).props, &mut id),
            EXR_OK
        );
        assert_eq!(exr_edit_block_at(doc, 1), original);
        let original_text = (*(*nested).runs).text;
        assert_eq!(
            exr_edit_set_run_text(doc, 20, 0, original_text.add(1), 4),
            EXR_OK
        );
        let modified = exr_edit_find_block(doc, 20);
        assert_eq!(CStr::from_ptr((*(*modified).runs).text), c"lpha");
        assert_eq!(exr_edit_undo(doc), EXR_OK);
        assert_eq!(exr_edit_find_block(doc, 20), nested);
        assert_eq!(exr_edit_redo(doc), EXR_OK);
        assert_eq!(exr_edit_find_block(doc, 20), modified);
        assert_eq!(exr_edit_table_insert_row(doc, 10, usize::MAX), EXR_OK);
        assert_eq!(exr_edit_table_cell_block_count(doc, 10, 0, 0), 1);
        assert_eq!(exr_edit_table_cell_block_count(doc, 10, 1, 0), 1);
        exr_edit_doc_free(doc);
    }
}

#[test]
fn rejected_input_latches_and_consulting_a_view_does_not() {
    let mut doc = null_mut();
    let mut other = null_mut();
    let seed = block(42, &[]);
    // SAFETY: invalid handles are checked by the registry. Bad lengths are
    // rejected before borrowing a range. Host array slots remain initialized.
    unsafe {
        for out in [&mut doc, &mut other] {
            assert_eq!(
                exr_edit_doc_create(null(), 0, &seed, 1, null(), 0, null(), out),
                EXR_OK
            );
        }
        let tx = exr_edit_begin(doc);
        assert!(!tx.is_null());
        assert!(exr_edit_table_cell_block_at(doc, 999, 0, 0, 0).is_null());
        assert_eq!(
            exr_edit_insert_run(doc, tx, 42, 0, c"text".as_ptr(), 4, null()),
            EXR_OK
        );
        let bad = exr_edit_run_props {
            italic: 2,
            ..Default::default()
        };
        assert_eq!(exr_edit_set_run_props(doc, 42, 0, &bad), EXR_ARGUMENT);
        assert_eq!(exr_edit_delete_block(doc, 42), EXR_ARGUMENT);
        assert_eq!(exr_edit_commit(tx), EXR_ARGUMENT);
        assert_eq!(exr_edit_commit(tx), EXR_ARGUMENT);
        assert_eq!((*exr_edit_find_block(doc, 42)).run_count, 0);
        assert_eq!(exr_edit_undo(doc), EXR_ARGUMENT);
        let tx = exr_edit_begin(doc);
        assert_eq!(
            exr_edit_insert_run(other, tx, 42, 0, c"test".as_ptr(), 4, null()),
            EXR_ARGUMENT
        );
        assert_eq!(exr_edit_rollback(tx), EXR_OK);
        let mut id = 99;
        assert_eq!(
            exr_edit_insert_paragraph(doc, 0, null(), usize::MAX, null(), &mut id),
            EXR_LIMIT
        );
        assert_eq!(id, 0);
        let tx = exr_edit_begin(doc);
        assert_eq!(
            exr_edit_insert_run(doc, tx, 42, 0, c"X".as_ptr(), 1, null()),
            EXR_OK
        );
        exr_edit_doc_free(doc);
        assert_eq!(exr_edit_rollback(tx), EXR_ARGUMENT);
        exr_edit_doc_free(other);
    }
}

#[test]
fn empty_docx_and_output_ownership() {
    let mut doc = null_mut();
    let mut data = null_mut();
    let mut size = 0;
    let mut error = exr_error::default();
    // SAFETY: keep the returned buffer live until after the new model has
    // deep-copied it. The SDK registry validates all releases and handles.
    unsafe {
        assert_eq!(
            exr_edit_doc_create(null(), 0, null(), 0, null(), 0, null(), &mut doc),
            EXR_OK
        );
        assert_eq!(
            exr_edit_docx_write(doc, &mut data, &mut size, &mut error),
            EXR_OK
        );
        exr_edit_doc_free(doc);
        assert_eq!(
            exr_edit_docx_read(data, size, null(), &mut doc, &mut error),
            EXR_OK
        );
        exr_free(data);
        let section = (*exr_edit_sections(doc, null_mut())).id;
        let mut out = null_mut();
        assert_eq!(
            exr_edit_set_header_footer_text(doc, section, 0, 0, c"Title".as_ptr(), 5),
            EXR_OK
        );
        assert_eq!(
            exr_edit_header_footer_text(doc, section, 0, 0, &mut out, &mut size),
            EXR_OK
        );
        assert_eq!(size, 5);
        exr_edit_doc_free(doc);
        assert_eq!(CStr::from_ptr(out), c"Title");
        exr_free(out.cast());
        let mut note = exr_edit_footnote {
            id: 99,
            ..Default::default()
        };
        assert_eq!(exr_edit_footnote_at(null(), 0, &mut note), EXR_ARGUMENT);
        assert_eq!(note.id, 0);
        assert_eq!(
            exr_edit_docx_write(null(), &mut data, &mut size, &mut error),
            EXR_ARGUMENT
        );
        assert!(data.is_null());
        assert_eq!(size, 0);
        assert_eq!(error.code, EXR_ARGUMENT);
    }
}
