// SPDX-License-Identifier: MIT

//! Core editable document model, validation, ID allocation, structural-sharing
//! transactions, undo/redo history, paragraph/run mutations, and footnotes
//! mirroring `src/docx_edit.c`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use exreader_core::error::{Error, Result};

use super::{
    CELL_PATCHED, CELL_REPLACED, EDIT_CELL_OPAQUE, EDIT_SIZE, EditAlignment, EditBlock,
    EditBlockKind, EditCell, EditDocument, EditFootnote, EditLineRule, EditOptions, EditParaProps,
    EditPart, EditRun, EditRunKind, EditRunProps, EditSection, EditTx,
};

static NEXT_DOC_INSTANCE: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_doc_instance() -> u64 {
    NEXT_DOC_INSTANCE.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Default)]
pub(crate) struct PackageState {
    pub(crate) sections: Vec<EditSection>,
    pub(crate) first_overrides: Vec<i8>,
    pub(crate) parts: Vec<EditPart>,
}

pub(crate) struct BlockChange {
    pub(crate) index: usize,
    pub(crate) before: Option<Arc<EditBlock>>,
    pub(crate) after: Option<Arc<EditBlock>>,
}

pub(crate) struct TxState {
    pub(crate) tx_id: u64,
    pub(crate) changes: Vec<BlockChange>,
    pub(crate) failed: Option<Error>,
    pub(crate) package_before: Arc<PackageState>,
    pub(crate) package_after: Option<Arc<PackageState>>,
}

#[derive(Clone, Copy)]
pub(crate) struct BlockLocation {
    pub(crate) index: usize,
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) block: usize,
    pub(crate) in_cell: bool,
}

pub(crate) fn is_valid_edit_utf8(s: &str) -> bool {
    !s.chars().any(|c| {
        let u = c as u32;
        (u < 32 && u != 9 && u != 10 && u != 13) || u == 0xfffe || u == 0xffff
    })
}

pub(crate) fn run_props_valid(p: &EditRunProps) -> bool {
    (p.present & !31u32) == 0
        && p.font.len() < 128
        && is_valid_edit_utf8(&p.font)
        && ((p.present & EDIT_SIZE) == 0 || (1..=1638).contains(&p.size_half_points))
        && p.color_rgb <= 0x00ff_ffff
}

pub(crate) fn para_props_valid(p: &EditParaProps) -> bool {
    (p.present & !127u32) == 0
        && matches!(
            p.alignment,
            EditAlignment::Left
                | EditAlignment::Center
                | EditAlignment::Right
                | EditAlignment::Justify
        )
        && matches!(
            p.line_rule,
            EditLineRule::Auto | EditLineRule::Exact | EditLineRule::AtLeast
        )
        && p.numbering_level <= 8
}

pub(crate) fn block_valid(b: &EditBlock) -> bool {
    if !para_props_valid(&b.props) {
        return false;
    }
    if b.kind != EditBlockKind::Paragraph && !b.runs.is_empty() {
        return false;
    }
    if b.kind == EditBlockKind::OpaqueBlock && b.opaque_xml.is_empty() {
        return false;
    }
    if b.kind == EditBlockKind::Table && b.table.is_none() && b.opaque_xml.is_empty() {
        return false;
    }
    if b.table.is_some() && b.kind != EditBlockKind::Table {
        return false;
    }
    if b.image.is_some() && b.kind != EditBlockKind::Image {
        return false;
    }
    if b.kind == EditBlockKind::Image {
        let Some(im) = b.image.as_ref() else {
            return false;
        };
        if im.data.is_empty()
            || im.width_emu <= 0
            || im.height_emu <= 0
            || (im.anchor_run_id != 0 && b.opaque_xml.is_empty())
        {
            return false;
        }
    }
    if let Some(t) = b.table.as_ref() {
        if t.rows.is_empty()
            || t.column_count == 0
            || t.column_count > 16_384
            || t.width_twips < 0
            || (t.changed & !7u32) != 0
            || ((t.changed & 4u32) != 0 && t.column_widths.is_none())
        {
            return false;
        }
        if let Some(ws) = t.column_widths.as_ref()
            && (ws.len() != t.column_count || ws.iter().any(|&w| w < 0))
        {
            return false;
        }
        for r in &t.rows {
            if r.cells.is_empty() {
                return false;
            }
            for c in &r.cells {
                if (c.unsupported & !15u32) != 0 {
                    return false;
                }
                for p in &c.blocks {
                    if !matches!(
                        p.kind,
                        EditBlockKind::Paragraph | EditBlockKind::OpaqueBlock
                    ) || !block_valid(p)
                    {
                        return false;
                    }
                }
            }
        }
    }
    for r in &b.runs {
        if !run_props_valid(&r.props) {
            return false;
        }
        match r.kind {
            EditRunKind::Text | EditRunKind::Footnote => {
                if !is_valid_edit_utf8(&r.text) {
                    return false;
                }
            }
            EditRunKind::OpaqueRun => {
                if r.opaque_xml.is_empty() || !r.text.is_empty() {
                    return false;
                }
            }
        }
    }
    true
}

pub(crate) fn cell_can_split(cell: &EditCell) -> bool {
    if (cell.unsupported & !EDIT_CELL_OPAQUE) != 0 {
        return false;
    }
    cell.blocks.iter().all(|b| {
        b.kind == EditBlockKind::Paragraph
            && b.runs
                .iter()
                .all(|r| matches!(r.kind, EditRunKind::Text | EditRunKind::Footnote))
    })
}

fn collect_block_ids(b: &EditBlock, out: &mut Vec<u64>) {
    out.push(b.id);
    for r in &b.runs {
        out.push(r.id);
    }
    if let Some(t) = b.table.as_ref() {
        for row in &t.rows {
            out.push(row.id);
            for c in &row.cells {
                out.push(c.id);
                for p in &c.blocks {
                    collect_block_ids(p, out);
                }
            }
        }
    }
}

fn block_bytes(b: &EditBlock) -> usize {
    let mut sum = size_of::<EditBlock>() + b.opaque_xml.capacity();
    for r in &b.runs {
        sum += size_of::<EditRun>()
            + r.text.capacity()
            + r.props.font.capacity()
            + r.opaque_xml.capacity();
    }
    if let Some(im) = b.image.as_ref() {
        sum += size_of::<super::EditImage>() + im.data.len();
    }
    if let Some(t) = b.table.as_ref() {
        sum += size_of::<super::EditTable>();
        if let Some(ws) = t.column_widths.as_ref() {
            sum += ws.capacity() * size_of::<i32>();
        }
        for row in &t.rows {
            sum += size_of::<super::EditRow>() + row.opaque_xml.capacity();
            for c in &row.cells {
                sum += size_of::<EditCell>() + c.opaque_xml.capacity();
                for p in &c.blocks {
                    sum += block_bytes(p);
                }
            }
        }
    }
    sum
}

pub(crate) fn anchor_position_in(
    p: &EditBlock,
    image: &EditBlock,
    occurrence: &mut usize,
) -> Option<(u64, usize, usize)> {
    let im = image.image.as_ref()?;
    for (i, r) in p.runs.iter().enumerate() {
        if r.id == im.anchor_run_id {
            if image.opaque_xml.is_empty() || r.opaque_xml.len() < image.opaque_xml.len() {
                return None;
            }
            let needle = image.opaque_xml.as_slice();
            let hay = r.opaque_xml.as_slice();
            for n in 0..=hay.len() - needle.len() {
                if &hay[n..n + needle.len()] == needle {
                    if *occurrence > 0 {
                        *occurrence -= 1;
                        continue;
                    }
                    return Some((p.id, i, n));
                }
            }
        }
    }
    if let Some(t) = p.table.as_ref() {
        for row in &t.rows {
            for c in &row.cells {
                for b in &c.blocks {
                    if let Some(pos) = anchor_position_in(b, image, occurrence) {
                        return Some(pos);
                    }
                }
            }
        }
    }
    None
}

fn find_anchor_position(
    blocks: &[Arc<EditBlock>],
    image: &EditBlock,
) -> Result<(u64, usize, usize)> {
    let Some(im) = image.image.as_ref() else {
        return Err(Error::argument("Block is not an image"));
    };
    if im.anchor_run_id == 0 {
        return Ok((0, 0, 0));
    }
    let mut occurrence = 0usize;
    for b in blocks {
        if let Some(vim) = b.image.as_ref()
            && vim.anchor_run_id == im.anchor_run_id
            && vim.anchor_offset < im.anchor_offset
            && b.opaque_xml == image.opaque_xml
        {
            occurrence += 1;
        }
    }
    for b in blocks {
        if let Some(pos) = anchor_position_in(b, image, &mut occurrence) {
            return Ok(pos);
        }
    }
    Err(Error::argument("Image anchor no longer exists"))
}

fn footnote_scan(
    b: &EditBlock,
    wanted: Option<usize>,
    id: u64,
    number: &mut usize,
) -> Option<EditFootnote> {
    for (i, r) in b.runs.iter().enumerate() {
        if r.kind == EditRunKind::Footnote {
            let index = *number;
            *number += 1;
            if (id != 0 && r.id == id) || (id == 0 && wanted == Some(index)) {
                return Some(EditFootnote {
                    id: r.id,
                    paragraph_id: b.id,
                    run_index: i,
                    number: index + 1,
                    text: r.text.clone(),
                });
            }
        }
    }
    if let Some(t) = b.table.as_ref() {
        for row in &t.rows {
            for c in &row.cells {
                for p in &c.blocks {
                    if let Some(found) = footnote_scan(p, wanted, id, number) {
                        return Some(found);
                    }
                }
            }
        }
    }
    None
}

fn mutable_anchor(
    b: &mut EditBlock,
    paragraph_id: u64,
    run_index: usize,
) -> Option<&mut EditBlock> {
    if b.id == paragraph_id && run_index < b.runs.len() {
        return Some(b);
    }
    if let Some(t) = b.table.as_mut() {
        for row in &mut t.rows {
            for c in &mut row.cells {
                for p in &mut c.blocks {
                    if let Some(found) = mutable_anchor(p, paragraph_id, run_index) {
                        if (c.changed & CELL_REPLACED) == 0 {
                            c.changed |= CELL_PATCHED;
                        }
                        return Some(found);
                    }
                }
            }
        }
    }
    None
}

impl EditDocument {
    /// Return default edit options (`undo_depth = 100`, `exr_edit_defaults`).
    pub fn defaults() -> EditOptions {
        EditOptions::default()
    }

    /// Seed an independent editable document (`exr_edit_doc_create`).
    ///
    /// Nonzero seed IDs are retained and must be globally unique; zero IDs are
    /// assigned. `section_id == 0` selects the first section. Passing empty
    /// `sections` creates a default Letter section with 1-inch margins.
    pub fn create(
        sections: &[EditSection],
        blocks: &[EditBlock],
        parts: &[EditPart],
        options: Option<EditOptions>,
    ) -> Result<Self> {
        let mut secs = if sections.is_empty() {
            vec![EditSection::letter_default()]
        } else {
            sections.to_vec()
        };
        let mut ids = Vec::new();
        for s in &secs {
            if s.page_width <= 0
                || s.page_height <= 0
                || s.margin_right < 0
                || s.margin_left < 0
                || s.header_distance < 0
                || s.footer_distance < 0
            {
                return Err(Error::argument("Invalid section dimensions"));
            }
            for r in s.header_refs.iter().chain(s.footer_refs.iter()) {
                if r.len() >= 128 || !is_valid_edit_utf8(r) {
                    return Err(Error::argument("Invalid section header/footer reference"));
                }
            }
            ids.push(s.id);
        }
        for b in blocks {
            if !block_valid(b) {
                return Err(Error::argument("Invalid block in edit document seed"));
            }
            collect_block_ids(b, &mut ids);
        }
        for (i, p) in parts.iter().enumerate() {
            if p.name.is_empty() || !is_valid_edit_utf8(&p.name) {
                return Err(Error::argument("Invalid part name"));
            }
            if parts[..i].iter().any(|prev| prev.name == p.name) {
                return Err(Error::argument("Duplicate part name"));
            }
            ids.push(p.id);
        }
        ids.sort_unstable();
        for w in ids.windows(2) {
            if w[0] != 0 && w[0] == w[1] {
                return Err(Error::argument("Duplicate seed edit ID"));
            }
        }
        let max_id = ids.last().copied().unwrap_or(0);
        if max_id == u64::MAX {
            return Err(Error::limit("Edit ID space exhausted"));
        }
        let mut doc = Self {
            instance_id: next_doc_instance(),
            package: Arc::new(PackageState::default()),
            blocks: Vec::with_capacity(blocks.len()),
            active: None,
            history: Vec::new(),
            cursor: 0,
            depth: options.unwrap_or_default().undo_depth,
            next_id: max_id + 1,
            next_tx_id: 1,
        };
        for s in &mut secs {
            if s.id == 0 {
                s.id = doc.fresh_id()?;
            }
        }
        let mut copied_parts = Vec::with_capacity(parts.len());
        for p in parts {
            let id = if p.id != 0 { p.id } else { doc.fresh_id()? };
            copied_parts.push(EditPart {
                id,
                name: p.name.clone(),
                data: Arc::clone(&p.data),
            });
        }
        let first_sec_id = secs[0].id;
        let first_overrides = vec![-1i8; secs.len()];
        doc.package = Arc::new(PackageState {
            sections: secs,
            first_overrides,
            parts: copied_parts,
        });
        for b in blocks {
            let mut copy = b.clone();
            if copy.section_id == 0 {
                copy.section_id = first_sec_id;
            }
            if !doc.package.sections.iter().any(|s| s.id == copy.section_id) {
                return Err(Error::argument("Block references unknown section"));
            }
            doc.assign_ids(&mut copy, false)?;
            doc.blocks.push(Arc::new(copy));
        }
        for b in &doc.blocks {
            if b.image.as_ref().is_some_and(|im| im.anchor_run_id != 0) {
                let _ = find_anchor_position(&doc.blocks, b)?;
            }
        }
        Ok(doc)
    }

    pub(crate) fn fresh_id(&mut self) -> Result<u64> {
        let id = self.next_id;
        if id == 0 {
            return Err(Error::limit("Edit ID space exhausted"));
        }
        self.next_id = id.checked_add(1).unwrap_or(0);
        Ok(id)
    }

    pub(crate) fn assign_ids(&mut self, b: &mut EditBlock, all: bool) -> Result<()> {
        if all || b.id == 0 {
            b.id = self.fresh_id()?;
        }
        for r in &mut b.runs {
            if all || r.id == 0 {
                r.id = self.fresh_id()?;
            }
        }
        let sec = b.section_id;
        if let Some(t) = b.table.as_mut() {
            for row in &mut t.rows {
                if all || row.id == 0 {
                    row.id = self.fresh_id()?;
                }
                for c in &mut row.cells {
                    if all || c.id == 0 {
                        c.id = self.fresh_id()?;
                    }
                    for p in &mut c.blocks {
                        p.section_id = sec;
                        self.assign_ids(p, all)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn ready(&self) -> Result<()> {
        if let Some(tx) = self.active.as_ref()
            && let Some(err) = tx.failed.as_ref()
        {
            return Err(err.clone());
        }
        Ok(())
    }

    pub(crate) fn fail(&mut self, err: Error) -> Error {
        if let Some(tx) = self.active.as_mut() {
            if let Some(latched) = tx.failed.as_ref() {
                return latched.clone();
            }
            tx.failed = Some(err.clone());
        }
        err
    }

    pub(crate) fn tx_ready(&mut self, tx: Option<&EditTx>) -> Result<()> {
        self.ready()?;
        let Some(tx) = tx else {
            return Err(self.fail(Error::argument("Transaction handle required")));
        };
        let valid = tx.doc_instance == self.instance_id
            && self
                .active
                .as_ref()
                .is_some_and(|active| active.tx_id == tx.tx_id);
        if !valid {
            return Err(self.fail(Error::argument("Invalid or inactive transaction handle")));
        }
        Ok(())
    }

    pub(crate) fn transaction_active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn first_override(&self, section_index: usize) -> i8 {
        self.package
            .first_overrides
            .get(section_index)
            .copied()
            .unwrap_or(-1)
    }

    pub(crate) fn find_index(&self, id: u64) -> Option<usize> {
        self.blocks.iter().position(|b| b.id == id)
    }

    pub(crate) fn locate_block(&self, id: u64) -> Option<BlockLocation> {
        if id == 0 {
            return None;
        }
        if let Some(index) = self.find_index(id) {
            return Some(BlockLocation {
                index,
                row: 0,
                col: 0,
                block: 0,
                in_cell: false,
            });
        }
        for (index, blk) in self.blocks.iter().enumerate() {
            let Some(t) = blk.table.as_ref() else {
                continue;
            };
            for (row_i, row) in t.rows.iter().enumerate() {
                for (col_i, cell) in row.cells.iter().enumerate() {
                    for (blk_i, p) in cell.blocks.iter().enumerate() {
                        if p.id == id {
                            return Some(BlockLocation {
                                index,
                                row: row_i,
                                col: col_i,
                                block: blk_i,
                                in_cell: true,
                            });
                        }
                    }
                }
            }
        }
        None
    }

    fn apply_change(&mut self, c: &BlockChange, forward: bool) {
        let (old, now) = if forward {
            (c.before.is_some(), c.after.as_ref())
        } else {
            (c.after.is_some(), c.before.as_ref())
        };
        match (old, now) {
            (true, Some(n)) => {
                self.blocks[c.index] = Arc::clone(n);
            }
            (false, Some(n)) => {
                self.blocks.insert(c.index, Arc::clone(n));
            }
            (true, None) => {
                self.blocks.remove(c.index);
            }
            (false, None) => {}
        }
    }

    pub(crate) fn modify(&mut self, changes: Vec<BlockChange>) -> Result<()> {
        let auto_tx = if self.active.is_none() {
            Some(self.begin()?)
        } else {
            None
        };
        let mut applied_changes = Vec::with_capacity(changes.len());
        for c in changes {
            self.apply_change(&c, true);
            applied_changes.push(c);
        }
        // Remove any anchor image views whose owning run/drawing disappeared.
        let mut i = self.blocks.len();
        while i > 0 {
            i -= 1;
            let is_anchor = self.blocks[i]
                .image
                .as_ref()
                .is_some_and(|im| im.anchor_run_id != 0);
            if is_anchor && find_anchor_position(&self.blocks, &self.blocks[i]).is_err() {
                let removed = self.blocks.remove(i);
                applied_changes.push(BlockChange {
                    index: i,
                    before: Some(removed),
                    after: None,
                });
            }
        }
        if let Some(tx) = self.active.as_mut() {
            tx.changes.extend(applied_changes);
        }
        if let Some(tx) = auto_tx {
            self.commit(tx)
        } else {
            Ok(())
        }
    }

    pub(crate) fn replace_top_block(
        &mut self,
        id: u64,
        replacement: Option<EditBlock>,
    ) -> Result<()> {
        self.ready()?;
        let Some(index) = self.find_index(id) else {
            return Err(self.fail(Error::argument("Block ID not found")));
        };
        let after = match replacement {
            Some(mut v) => {
                if !block_valid(&v) || v.id != id || v.section_id != self.blocks[index].section_id {
                    return Err(self.fail(Error::argument("Invalid block replacement")));
                }
                self.assign_ids(&mut v, false).map_err(|e| self.fail(e))?;
                Some(Arc::new(v))
            }
            None => None,
        };
        let before = Some(Arc::clone(&self.blocks[index]));
        self.modify(vec![BlockChange {
            index,
            before,
            after,
        }])
    }

    pub(crate) fn insert_top_block(&mut self, after_id: u64, mut view: EditBlock) -> Result<u64> {
        self.ready()?;
        if !block_valid(&view) {
            return Err(self.fail(Error::argument("Invalid block")));
        }
        let index = if after_id != 0 {
            let Some(i) = self.find_index(after_id) else {
                return Err(self.fail(Error::argument("Anchor block ID not found")));
            };
            view.section_id = self.blocks[i].section_id;
            i + 1
        } else {
            view.section_id = self.package.sections[0].id;
            0
        };
        self.assign_ids(&mut view, true).map_err(|e| self.fail(e))?;
        let id = view.id;
        self.modify(vec![BlockChange {
            index,
            before: None,
            after: Some(Arc::new(view)),
        }])?;
        Ok(id)
    }

    pub(crate) fn package_update(
        &mut self,
        section_index: usize,
        section_value: Option<EditSection>,
        part_updates: &[(&str, Arc<[u8]>)],
        first_override: i8,
    ) -> Result<()> {
        self.ready()?;
        if section_index >= self.package.sections.len() || !(-1..=1).contains(&first_override) {
            return Err(self.fail(Error::argument("Invalid package update")));
        }
        let mut next = (*self.package).clone();
        if first_override >= 0 {
            next.first_overrides[section_index] = first_override;
        }
        if let Some(sv) = section_value {
            next.sections[section_index] = sv;
        }
        for (name, data) in part_updates {
            if name.is_empty() {
                return Err(self.fail(Error::argument("Empty part name")));
            }
            if let Some(existing) = next.parts.iter_mut().find(|p| p.name == *name) {
                existing.data = Arc::clone(data);
            } else {
                let id = self.fresh_id().map_err(|e| self.fail(e))?;
                next.parts.push(EditPart {
                    id,
                    name: (*name).to_owned(),
                    data: Arc::clone(data),
                });
            }
        }
        let auto_tx = if self.active.is_none() {
            Some(self.begin()?)
        } else {
            None
        };
        self.package = Arc::new(next);
        if let Some(tx) = auto_tx {
            self.commit(tx)
        } else {
            Ok(())
        }
    }

    /// Begin a new non-nested transaction (`exr_edit_begin`).
    pub fn begin(&mut self) -> Result<EditTx> {
        if self.active.is_some() {
            return Err(Error::argument("Nested transactions are not supported"));
        }
        let tx_id = self.next_tx_id;
        self.next_tx_id = tx_id.wrapping_add(1).max(1);
        self.active = Some(TxState {
            tx_id,
            changes: Vec::new(),
            failed: None,
            package_before: Arc::clone(&self.package),
            package_after: None,
        });
        Ok(EditTx {
            doc_instance: self.instance_id,
            tx_id,
        })
    }

    /// Commit the active transaction (`exr_edit_commit`).
    ///
    /// If any command failed inside the transaction, the entire transaction is
    /// rolled back and that latched error is returned. Empty commits preserve redo.
    #[allow(clippy::needless_pass_by_value)]
    pub fn commit(&mut self, tx: EditTx) -> Result<()> {
        let Some(mut state) = self.active.take() else {
            return Err(Error::argument("No active transaction"));
        };
        if tx.doc_instance != self.instance_id || state.tx_id != tx.tx_id {
            self.active = Some(state);
            return Err(Error::argument("Invalid transaction handle"));
        }
        if let Some(err) = state.failed.take() {
            for c in state.changes.iter().rev() {
                self.apply_change(c, false);
            }
            self.package = state.package_before;
            return Err(err);
        }
        let pkg_changed = !Arc::ptr_eq(&state.package_before, &self.package);
        if state.changes.is_empty() && !pkg_changed {
            return Ok(());
        }
        state.package_after = Some(Arc::clone(&self.package));
        self.history.truncate(self.cursor);
        if self.depth == 0 {
            return Ok(());
        }
        if self.history.len() == self.depth {
            self.history.remove(0);
        }
        self.history.push(state);
        self.cursor = self.history.len();
        Ok(())
    }

    /// Roll back the active transaction (`exr_edit_rollback`).
    #[allow(clippy::needless_pass_by_value)]
    pub fn rollback(&mut self, tx: EditTx) -> Result<()> {
        let Some(state) = self.active.take() else {
            return Err(Error::argument("No active transaction"));
        };
        if tx.doc_instance != self.instance_id || state.tx_id != tx.tx_id {
            self.active = Some(state);
            return Err(Error::argument("Invalid transaction handle"));
        }
        for c in state.changes.iter().rev() {
            self.apply_change(c, false);
        }
        self.package = state.package_before;
        Ok(())
    }

    /// Undo the most recent committed transaction (`exr_edit_undo`).
    pub fn undo(&mut self) -> Result<()> {
        if self.active.is_some() || self.cursor == 0 {
            return Err(Error::argument("Cannot undo"));
        }
        self.cursor -= 1;
        let tx = std::mem::replace(
            &mut self.history[self.cursor],
            TxState {
                tx_id: 0,
                changes: Vec::new(),
                failed: None,
                package_before: Arc::clone(&self.package),
                package_after: None,
            },
        );
        for c in tx.changes.iter().rev() {
            self.apply_change(c, false);
        }
        self.package = Arc::clone(&tx.package_before);
        self.history[self.cursor] = tx;
        Ok(())
    }

    /// Redo the next undone transaction (`exr_edit_redo`).
    pub fn redo(&mut self) -> Result<()> {
        if self.active.is_some() || self.cursor == self.history.len() {
            return Err(Error::argument("Cannot redo"));
        }
        let tx = std::mem::replace(
            &mut self.history[self.cursor],
            TxState {
                tx_id: 0,
                changes: Vec::new(),
                failed: None,
                package_before: Arc::clone(&self.package),
                package_after: None,
            },
        );
        for c in &tx.changes {
            self.apply_change(c, true);
        }
        if let Some(after) = tx.package_after.as_ref() {
            self.package = Arc::clone(after);
        }
        self.history[self.cursor] = tx;
        self.cursor += 1;
        Ok(())
    }

    /// Number of top-level blocks (`exr_edit_block_count`).
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// Borrow a top-level block by index (`exr_edit_block_at`).
    pub fn block_at(&self, index: usize) -> Option<&EditBlock> {
        self.blocks.get(index).map(Arc::as_ref)
    }

    /// Share immutable top-level blocks with incremental consumers. Cloning an
    /// entry pins that block across later edits, undo and redo without copying
    /// the runs, retained XML, table data or images.
    pub fn snapshot_blocks(&self) -> &[Arc<EditBlock>] {
        &self.blocks
    }

    /// Find a top-level or table-cell block by ID (`exr_edit_find_block`).
    pub fn find_block(&self, id: u64) -> Option<&EditBlock> {
        let loc = self.locate_block(id)?;
        if loc.in_cell {
            let t = self.blocks[loc.index].table.as_ref()?;
            t.rows[loc.row].cells[loc.col].blocks.get(loc.block)
        } else {
            Some(self.blocks[loc.index].as_ref())
        }
    }

    /// Borrow document sections (`exr_edit_sections`).
    pub fn sections(&self) -> &[EditSection] {
        &self.package.sections
    }

    /// Borrow retained OPC package parts (`exr_edit_parts`).
    pub fn parts(&self) -> &[EditPart] {
        &self.package.parts
    }

    /// Approximate retained model allocation bytes including history (`exr_edit_memory_bytes`).
    pub fn memory_bytes(&self) -> usize {
        fn account_block(seen_blocks: &mut BTreeSet<usize>, total: &mut usize, b: &Arc<EditBlock>) {
            if seen_blocks.insert(Arc::as_ptr(b) as usize) {
                *total += block_bytes(b);
            }
        }
        fn account_pkg(
            seen_pkgs: &mut BTreeSet<usize>,
            seen_parts: &mut BTreeSet<usize>,
            total: &mut usize,
            p: &Arc<PackageState>,
        ) {
            if seen_pkgs.insert(Arc::as_ptr(p) as usize) {
                *total += size_of::<PackageState>()
                    + p.sections.len() * size_of::<EditSection>()
                    + p.first_overrides.len()
                    + p.parts.len() * size_of::<EditPart>();
                for part in &p.parts {
                    *total += part.name.capacity();
                    if seen_parts.insert(Arc::as_ptr(&part.data).cast::<u8>() as usize) {
                        *total += part.data.len();
                    }
                }
            }
        }
        fn account_tx(
            seen_blocks: &mut BTreeSet<usize>,
            seen_pkgs: &mut BTreeSet<usize>,
            seen_parts: &mut BTreeSet<usize>,
            total: &mut usize,
            tx: &TxState,
        ) {
            *total += size_of::<TxState>() + tx.changes.capacity() * size_of::<BlockChange>();
            account_pkg(seen_pkgs, seen_parts, total, &tx.package_before);
            if let Some(after) = tx.package_after.as_ref() {
                account_pkg(seen_pkgs, seen_parts, total, after);
            }
            for c in &tx.changes {
                if let Some(b) = c.before.as_ref() {
                    account_block(seen_blocks, total, b);
                }
                if let Some(a) = c.after.as_ref() {
                    account_block(seen_blocks, total, a);
                }
            }
        }
        let mut seen_blocks = BTreeSet::new();
        let mut seen_pkgs = BTreeSet::new();
        let mut seen_parts = BTreeSet::new();
        let mut total = size_of::<Self>() + self.blocks.capacity() * size_of::<Arc<EditBlock>>();
        for b in &self.blocks {
            account_block(&mut seen_blocks, &mut total, b);
        }
        account_pkg(&mut seen_pkgs, &mut seen_parts, &mut total, &self.package);
        if let Some(tx) = self.active.as_ref() {
            account_tx(
                &mut seen_blocks,
                &mut seen_pkgs,
                &mut seen_parts,
                &mut total,
                tx,
            );
        }
        for tx in &self.history {
            account_tx(
                &mut seen_blocks,
                &mut seen_pkgs,
                &mut seen_parts,
                &mut total,
                tx,
            );
        }
        total
    }

    /// Locate an imported image view in its owning paragraph (`exr_edit_image_position`).
    pub fn image_position(&self, block: &EditBlock) -> Result<(u64, usize, usize)> {
        let is_current = self.blocks.iter().any(|b| std::ptr::eq(b.as_ref(), block));
        if !is_current || block.kind != EditBlockKind::Image || block.image.is_none() {
            return Err(Error::argument("Invalid or stale image block view"));
        }
        find_anchor_position(&self.blocks, block)
    }

    fn cell_splice(
        &mut self,
        loc: BlockLocation,
        at: usize,
        remove: usize,
        insert: Option<EditBlock>,
    ) -> Result<()> {
        let mut table_block = (*self.blocks[loc.index]).clone();
        let table = table_block
            .table
            .as_mut()
            .ok_or_else(|| self.fail(Error::argument("Owning table missing")))?;
        let cell = &mut table.rows[loc.row].cells[loc.col];
        let next_len = cell.blocks.len() - remove + usize::from(insert.is_some());
        if next_len == 0 {
            return Err(self.fail(Error::unsupported("Cannot leave cell completely empty")));
        }
        cell.blocks.drain(at..at + remove);
        if let Some(b) = insert {
            cell.blocks.insert(at, b);
        }
        cell.changed = (cell.changed & !CELL_PATCHED) | CELL_REPLACED;
        self.replace_top_block(table_block.id, Some(table_block))
    }

    fn cell_paragraph_splice(
        &mut self,
        loc: BlockLocation,
        insert: Option<EditBlock>,
    ) -> Result<u64> {
        let mut owner = (*self.blocks[loc.index]).clone();
        let sec = owner.section_id;
        let cell_ref = &self.blocks[loc.index].table.as_ref().unwrap().rows[loc.row].cells[loc.col];
        if !cell_can_split(cell_ref) {
            return Err(self.fail(Error::unsupported(
                "Protected table cell cannot be modified",
            )));
        }
        if insert.is_none() && cell_ref.blocks.len() == 1 {
            return Err(self.fail(Error::unsupported("Cannot delete the sole cell paragraph")));
        }
        let mut out_id = 0u64;
        if let Some(mut new_p) = insert {
            new_p.section_id = sec;
            self.assign_ids(&mut new_p, true)
                .map_err(|e| self.fail(e))?;
            out_id = new_p.id;
            let cell = &mut owner.table.as_mut().unwrap().rows[loc.row].cells[loc.col];
            cell.blocks.insert(loc.block + 1, new_p);
            cell.changed = (cell.changed & !CELL_PATCHED) | CELL_REPLACED;
        } else {
            let cell = &mut owner.table.as_mut().unwrap().rows[loc.row].cells[loc.col];
            cell.blocks.remove(loc.block);
            cell.changed = (cell.changed & !CELL_PATCHED) | CELL_REPLACED;
        }
        let before = Some(Arc::clone(&self.blocks[loc.index]));
        self.modify(vec![BlockChange {
            index: loc.index,
            before,
            after: Some(Arc::new(owner)),
        }])?;
        Ok(out_id)
    }

    /// Insert a paragraph after `after_id` (0 prepends; cell paragraph anchors insert inside that cell)
    /// (`exr_edit_insert_paragraph`).
    pub fn insert_paragraph(
        &mut self,
        after_id: u64,
        runs: &[EditRun],
        props: Option<&EditParaProps>,
    ) -> Result<u64> {
        self.ready()?;
        let mut v = EditBlock {
            id: 0,
            section_id: 0,
            kind: EditBlockKind::Paragraph,
            props: props.cloned().unwrap_or_default(),
            runs: runs.to_vec(),
            opaque_xml: Vec::new(),
            table: None,
            image: None,
        };
        if !block_valid(&v) {
            return Err(self.fail(Error::argument("Invalid paragraph or run")));
        }
        if after_id != 0 {
            if let Some(index) = self.find_index(after_id) {
                v.section_id = self.blocks[index].section_id;
                self.assign_ids(&mut v, true).map_err(|e| self.fail(e))?;
                let id = v.id;
                self.modify(vec![BlockChange {
                    index: index + 1,
                    before: None,
                    after: Some(Arc::new(v)),
                }])?;
                return Ok(id);
            }
            let Some(loc) = self.locate_block(after_id) else {
                return Err(self.fail(Error::argument("Paragraph anchor ID not found")));
            };
            if !loc.in_cell {
                return Err(self.fail(Error::argument("Paragraph anchor ID not found")));
            }
            return self.cell_paragraph_splice(loc, Some(v));
        }
        v.section_id = self.package.sections[0].id;
        self.assign_ids(&mut v, true).map_err(|e| self.fail(e))?;
        let id = v.id;
        self.modify(vec![BlockChange {
            index: 0,
            before: None,
            after: Some(Arc::new(v)),
        }])?;
        Ok(id)
    }

    /// Split a paragraph at `(run_index, byte_offset)` (`exr_edit_split_paragraph`).
    pub fn split_paragraph(
        &mut self,
        block_id: u64,
        run_index: usize,
        byte_offset: usize,
    ) -> Result<()> {
        self.ready()?;
        let Some(loc) = self.locate_block(block_id) else {
            return Err(self.fail(Error::argument("Block ID not found")));
        };
        let target = if loc.in_cell {
            let cell = &self.blocks[loc.index].table.as_ref().unwrap().rows[loc.row].cells[loc.col];
            if !cell_can_split(cell) {
                return Err(self.fail(Error::unsupported("Protected cell cannot be split")));
            }
            cell.blocks[loc.block].clone()
        } else {
            (*self.blocks[loc.index]).clone()
        };
        if target.kind != EditBlockKind::Paragraph {
            return Err(self.fail(Error::unsupported("Only paragraphs can be split")));
        }
        if run_index > target.runs.len() || (run_index == target.runs.len() && byte_offset != 0) {
            return Err(self.fail(Error::argument("Split position out of range")));
        }
        let mut left_runs = Vec::new();
        let mut right_runs = Vec::new();
        if run_index == target.runs.len() {
            left_runs.clone_from(&target.runs);
        } else {
            let r = &target.runs[run_index];
            if r.kind == EditRunKind::Text {
                if byte_offset > r.text.len() || !r.text.is_char_boundary(byte_offset) {
                    return Err(self.fail(Error::argument("Split offset not on UTF-8 boundary")));
                }
                if byte_offset == 0 {
                    left_runs.extend_from_slice(&target.runs[..run_index]);
                    right_runs.extend_from_slice(&target.runs[run_index..]);
                } else if byte_offset == r.text.len() {
                    left_runs.extend_from_slice(&target.runs[..=run_index]);
                    right_runs.extend_from_slice(&target.runs[run_index + 1..]);
                } else {
                    left_runs.extend_from_slice(&target.runs[..run_index]);
                    let mut left_frag = r.clone();
                    left_frag.text.truncate(byte_offset);
                    left_runs.push(left_frag);
                    let mut right_frag = r.clone();
                    right_frag.id = self.fresh_id().map_err(|e| self.fail(e))?;
                    r.text[byte_offset..].clone_into(&mut right_frag.text);
                    right_runs.push(right_frag);
                    right_runs.extend_from_slice(&target.runs[run_index + 1..]);
                }
            } else {
                if byte_offset != 0 {
                    return Err(self.fail(Error::argument(
                        "Opaque/footnote run split requires offset 0",
                    )));
                }
                left_runs.extend_from_slice(&target.runs[..run_index]);
                right_runs.extend_from_slice(&target.runs[run_index..]);
            }
        }
        let new_id = self.fresh_id().map_err(|e| self.fail(e))?;
        let left = EditBlock {
            runs: left_runs,
            ..target.clone()
        };
        let right = EditBlock {
            id: new_id,
            runs: right_runs,
            ..target
        };
        if loc.in_cell {
            let mut owner = (*self.blocks[loc.index]).clone();
            let cell = &mut owner.table.as_mut().unwrap().rows[loc.row].cells[loc.col];
            cell.blocks[loc.block] = left;
            cell.blocks.insert(loc.block + 1, right);
            cell.changed = (cell.changed & !CELL_PATCHED) | CELL_REPLACED;
            let before = Some(Arc::clone(&self.blocks[loc.index]));
            self.modify(vec![BlockChange {
                index: loc.index,
                before,
                after: Some(Arc::new(owner)),
            }])
        } else {
            let before = Some(Arc::clone(&self.blocks[loc.index]));
            self.modify(vec![
                BlockChange {
                    index: loc.index,
                    before,
                    after: Some(Arc::new(left)),
                },
                BlockChange {
                    index: loc.index + 1,
                    before: None,
                    after: Some(Arc::new(right)),
                },
            ])
        }
    }

    fn set_props_inner(
        &mut self,
        block_id: u64,
        run_index: usize,
        para: Option<&EditParaProps>,
        run: Option<&EditRunProps>,
    ) -> Result<()> {
        self.ready()?;
        if (para.is_none() && run.is_none())
            || para.is_some_and(|p| !para_props_valid(p))
            || run.is_some_and(|p| !run_props_valid(p))
        {
            return Err(self.fail(Error::argument("Invalid properties")));
        }
        let Some(loc) = self.locate_block(block_id) else {
            return Err(self.fail(Error::argument("Block ID not found")));
        };
        let mut target = if loc.in_cell {
            let cell = &self.blocks[loc.index].table.as_ref().unwrap().rows[loc.row].cells[loc.col];
            if !cell_can_split(cell) {
                return Err(self.fail(Error::unsupported("Protected cell cannot be edited")));
            }
            cell.blocks[loc.block].clone()
        } else {
            (*self.blocks[loc.index]).clone()
        };
        if target.kind != EditBlockKind::Paragraph {
            return Err(self.fail(Error::unsupported("Properties apply to paragraphs only")));
        }
        if let Some(rp) = run {
            let Some(r) = target.runs.get_mut(run_index) else {
                return Err(self.fail(Error::argument("Run index out of range")));
            };
            if r.kind != EditRunKind::Text {
                return Err(self.fail(Error::unsupported("Run is not editable text")));
            }
            r.props = rp.clone();
        }
        if let Some(pp) = para {
            target.props = pp.clone();
        }
        if loc.in_cell {
            self.cell_splice(loc, loc.block, 1, Some(target))
        } else {
            let before = Some(Arc::clone(&self.blocks[loc.index]));
            self.modify(vec![BlockChange {
                index: loc.index,
                before,
                after: Some(Arc::new(target)),
            }])
        }
    }

    /// Replace paragraph properties (`exr_edit_set_paragraph_props`).
    pub fn set_paragraph_props(&mut self, block_id: u64, props: &EditParaProps) -> Result<()> {
        self.set_props_inner(block_id, 0, Some(props), None)
    }

    /// Replace run properties on a TEXT run (`exr_edit_set_run_props`).
    pub fn set_run_props(
        &mut self,
        block_id: u64,
        run_index: usize,
        props: &EditRunProps,
    ) -> Result<()> {
        self.set_props_inner(block_id, run_index, None, Some(props))
    }

    /// Replace the UTF-8 text of one TEXT run (`exr_edit_set_run_text`).
    pub fn set_run_text(&mut self, block_id: u64, run_index: usize, text: &str) -> Result<()> {
        self.ready()?;
        if !is_valid_edit_utf8(text) {
            return Err(self.fail(Error::argument("Invalid UTF-8/XML text")));
        }
        let Some(loc) = self.locate_block(block_id) else {
            return Err(self.fail(Error::argument("Block ID not found")));
        };
        let mut owner = (*self.blocks[loc.index]).clone();
        let target = if loc.in_cell {
            let cell = &mut owner.table.as_mut().unwrap().rows[loc.row].cells[loc.col];
            if !cell_can_split(cell) {
                return Err(self.fail(Error::unsupported("Protected cell cannot be edited")));
            }
            if (cell.changed & CELL_REPLACED) == 0 {
                cell.changed |= CELL_PATCHED;
            }
            &mut cell.blocks[loc.block]
        } else {
            &mut owner
        };
        if target.kind != EditBlockKind::Paragraph {
            return Err(self.fail(Error::unsupported("Block is not a paragraph")));
        }
        let Some(r) = target.runs.get_mut(run_index) else {
            return Err(self.fail(Error::argument("Run index out of range")));
        };
        if r.kind != EditRunKind::Text {
            return Err(self.fail(Error::unsupported("Run is not editable text")));
        }
        text.clone_into(&mut r.text);
        let before = Some(Arc::clone(&self.blocks[loc.index]));
        self.modify(vec![BlockChange {
            index: loc.index,
            before,
            after: Some(Arc::new(owner)),
        }])
    }

    /// Insert a new non-empty TEXT run inside an active transaction (`exr_edit_insert_run`).
    pub fn insert_run(
        &mut self,
        tx: Option<&EditTx>,
        paragraph_id: u64,
        run_index: usize,
        text: &str,
        props: Option<&EditRunProps>,
    ) -> Result<()> {
        self.tx_ready(tx)?;
        if text.is_empty()
            || !is_valid_edit_utf8(text)
            || props.is_some_and(|p| !run_props_valid(p))
        {
            return Err(self.fail(Error::argument("Invalid run text or properties")));
        }
        let Some(loc) = self.locate_block(paragraph_id) else {
            return Err(self.fail(Error::argument("Paragraph ID not found")));
        };
        let mut target = if loc.in_cell {
            let cell = &self.blocks[loc.index].table.as_ref().unwrap().rows[loc.row].cells[loc.col];
            if !cell_can_split(cell) {
                return Err(self.fail(Error::unsupported("Protected cell cannot be edited")));
            }
            cell.blocks[loc.block].clone()
        } else {
            (*self.blocks[loc.index]).clone()
        };
        if target.kind != EditBlockKind::Paragraph {
            return Err(self.fail(Error::unsupported("Block is not a paragraph")));
        }
        if run_index > target.runs.len() {
            return Err(self.fail(Error::argument("Run index out of range")));
        }
        let id = self.fresh_id().map_err(|e| self.fail(e))?;
        target.runs.insert(
            run_index,
            EditRun {
                id,
                kind: EditRunKind::Text,
                text: text.to_owned(),
                props: props.cloned().unwrap_or_default(),
                opaque_xml: Vec::new(),
            },
        );
        if loc.in_cell {
            self.cell_splice(loc, loc.block, 1, Some(target))
        } else {
            let before = Some(Arc::clone(&self.blocks[loc.index]));
            self.modify(vec![BlockChange {
                index: loc.index,
                before,
                after: Some(Arc::new(target)),
            }])
        }
    }

    fn delete_anchor_view(&mut self, index: usize) -> Result<()> {
        let image = Arc::clone(&self.blocks[index]);
        let (paragraph_id, run_index, offset) =
            find_anchor_position(&self.blocks, &image).map_err(|e| self.fail(e))?;
        let mut owner_index = None;
        for (i, blk) in self.blocks.iter().enumerate() {
            let mut occ = 0usize;
            if anchor_position_in(blk, &image, &mut occ).is_some() {
                owner_index = Some(i);
                break;
            }
        }
        let Some(oi) = owner_index else {
            return Err(self.fail(Error::argument("Anchor owner not found")));
        };
        let mut owner = (*self.blocks[oi]).clone();
        let para = mutable_anchor(&mut owner, paragraph_id, run_index)
            .ok_or_else(|| self.fail(Error::argument("Anchor paragraph not found")))?;
        let r = &mut para.runs[run_index];
        let rm_len = image.opaque_xml.len();
        r.opaque_xml.drain(offset..offset + rm_len);
        if r.opaque_xml.is_empty() && r.kind == EditRunKind::OpaqueRun {
            para.runs.remove(run_index);
        }
        let changes = vec![
            BlockChange {
                index: oi,
                before: Some(Arc::clone(&self.blocks[oi])),
                after: Some(Arc::new(owner)),
            },
            BlockChange {
                index,
                before: Some(image),
                after: None,
            },
        ];
        self.modify(changes)
    }

    /// Delete a paragraph, page break, cell paragraph, or image anchor (`exr_edit_delete_block`).
    pub fn delete_block(&mut self, block_id: u64) -> Result<()> {
        self.ready()?;
        let Some(index) = self.find_index(block_id) else {
            let Some(loc) = self.locate_block(block_id) else {
                return Err(self.fail(Error::argument("Block ID not found")));
            };
            if !loc.in_cell {
                return Err(self.fail(Error::argument("Block ID not found")));
            }
            return self.cell_paragraph_splice(loc, None).map(|_| ());
        };
        let blk = &self.blocks[index];
        if matches!(blk.kind, EditBlockKind::Table | EditBlockKind::OpaqueBlock) {
            return Err(self.fail(Error::unsupported(
                "Tables and opaque blocks cannot be deleted with delete_block",
            )));
        }
        if blk.image.as_ref().is_some_and(|im| im.anchor_run_id != 0) {
            return self.delete_anchor_view(index);
        }
        let before = Some(Arc::clone(blk));
        self.modify(vec![BlockChange {
            index,
            before,
            after: None,
        }])
    }

    /// Count body footnote references (including table cells) (`exr_edit_footnote_count`).
    pub fn footnote_count(&self) -> usize {
        let mut number = 0usize;
        for b in &self.blocks {
            let _ = footnote_scan(b, None, 0, &mut number);
        }
        number
    }

    /// Look up one footnote reference in document order (`exr_edit_footnote_at`).
    pub fn footnote_at(&self, index: usize) -> Result<EditFootnote> {
        let mut number = 0usize;
        for b in &self.blocks {
            if let Some(found) = footnote_scan(b, Some(index), 0, &mut number) {
                return Ok(found);
            }
        }
        Err(Error::argument("Footnote index out of range"))
    }

    fn find_footnote_by_id(&self, id: u64) -> Option<EditFootnote> {
        if id == 0 {
            return None;
        }
        let mut number = 0usize;
        for b in &self.blocks {
            if let Some(found) = footnote_scan(b, None, id, &mut number) {
                return Some(found);
            }
        }
        None
    }

    /// Insert a footnote reference before `run_index` or by splitting a TEXT run at
    /// `byte_offset` (`exr_edit_footnote_insert`).
    pub fn footnote_insert(
        &mut self,
        paragraph_id: u64,
        run_index: usize,
        byte_offset: usize,
        text: &str,
    ) -> Result<u64> {
        self.ready()?;
        if !is_valid_edit_utf8(text) {
            return Err(self.fail(Error::argument("Invalid footnote text")));
        }
        let Some(loc) = self.locate_block(paragraph_id) else {
            return Err(self.fail(Error::argument("Paragraph ID not found")));
        };
        let mut target = if loc.in_cell {
            let cell = &self.blocks[loc.index].table.as_ref().unwrap().rows[loc.row].cells[loc.col];
            if !cell_can_split(cell) {
                return Err(self.fail(Error::unsupported(
                    "Protected cell cannot hold new footnote",
                )));
            }
            cell.blocks[loc.block].clone()
        } else {
            (*self.blocks[loc.index]).clone()
        };
        if target.kind != EditBlockKind::Paragraph {
            return Err(self.fail(Error::unsupported("Block is not a paragraph")));
        }
        if run_index > target.runs.len() || (run_index == target.runs.len() && byte_offset != 0) {
            return Err(self.fail(Error::argument("Footnote position out of range")));
        }
        let note_id = self.fresh_id().map_err(|e| self.fail(e))?;
        let note_run = EditRun {
            id: note_id,
            kind: EditRunKind::Footnote,
            text: text.to_owned(),
            props: EditRunProps::default(),
            opaque_xml: Vec::new(),
        };
        if run_index == target.runs.len() {
            target.runs.push(note_run);
        } else {
            let r = &target.runs[run_index];
            if r.kind == EditRunKind::Text {
                if byte_offset > r.text.len() || !r.text.is_char_boundary(byte_offset) {
                    return Err(self.fail(Error::argument("Footnote offset not on UTF-8 boundary")));
                }
                if byte_offset == 0 {
                    target.runs.insert(run_index, note_run);
                } else if byte_offset == r.text.len() {
                    target.runs.insert(run_index + 1, note_run);
                } else {
                    let mut right = r.clone();
                    right.id = self.fresh_id().map_err(|e| self.fail(e))?;
                    r.text[byte_offset..].clone_into(&mut right.text);
                    target.runs[run_index].text.truncate(byte_offset);
                    target.runs.insert(run_index + 1, note_run);
                    target.runs.insert(run_index + 2, right);
                }
            } else {
                if byte_offset != 0 {
                    return Err(self.fail(Error::argument(
                        "Opaque/footnote run requires byte_offset 0",
                    )));
                }
                target.runs.insert(run_index, note_run);
            }
        }
        let res = if loc.in_cell {
            self.cell_splice(loc, loc.block, 1, Some(target))
        } else {
            let before = Some(Arc::clone(&self.blocks[loc.index]));
            self.modify(vec![BlockChange {
                index: loc.index,
                before,
                after: Some(Arc::new(target)),
            }])
        };
        res.map(|()| note_id)
    }

    fn footnote_change(&mut self, id: u64, text: Option<&str>) -> Result<()> {
        self.ready()?;
        if let Some(t) = text
            && !is_valid_edit_utf8(t)
        {
            return Err(self.fail(Error::argument("Invalid footnote text")));
        }
        let Some(note) = self.find_footnote_by_id(id) else {
            return Err(self.fail(Error::argument("Footnote ID not found")));
        };
        let Some(loc) = self.locate_block(note.paragraph_id) else {
            return Err(self.fail(Error::argument("Footnote paragraph not found")));
        };
        let mut target = if loc.in_cell {
            let cell = &self.blocks[loc.index].table.as_ref().unwrap().rows[loc.row].cells[loc.col];
            if !cell_can_split(cell) {
                return Err(self.fail(Error::unsupported("Protected cell footnote cannot change")));
            }
            cell.blocks[loc.block].clone()
        } else {
            (*self.blocks[loc.index]).clone()
        };
        if let Some(new_text) = text {
            new_text.clone_into(&mut target.runs[note.run_index].text);
        } else {
            target.runs.remove(note.run_index);
        }
        if loc.in_cell {
            self.cell_splice(loc, loc.block, 1, Some(target))
        } else {
            let before = Some(Arc::clone(&self.blocks[loc.index]));
            self.modify(vec![BlockChange {
                index: loc.index,
                before,
                after: Some(Arc::new(target)),
            }])
        }
    }

    /// Replace a footnote's content (`exr_edit_footnote_set_text`).
    pub fn footnote_set_text(&mut self, id: u64, text: &str) -> Result<()> {
        self.footnote_change(id, Some(text))
    }

    /// Delete a footnote reference and automatically renumber later notes (`exr_edit_footnote_delete`).
    pub fn footnote_delete(&mut self, id: u64) -> Result<()> {
        self.footnote_change(id, None)
    }
}

impl EditSection {
    /// Default US Letter portrait section with 1-inch margins.
    pub fn letter_default() -> Self {
        Self {
            id: 0,
            page_width: 12240,
            page_height: 15840,
            margin_top: 1440,
            margin_right: 1440,
            margin_bottom: 1440,
            margin_left: 1440,
            header_distance: 720,
            footer_distance: 720,
            landscape: false,
            header_refs: Default::default(),
            footer_refs: Default::default(),
        }
    }
}
