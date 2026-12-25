// SPDX-License-Identifier: MIT
//! Borrowed C projections. Each top-level Arc owns a separate arena for
//! NUL-terminated strings and contiguous wire arrays. XML, grids and encoded
//! image bytes point into immutable model storage pinned by the same Arc.

use super::*;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::sync::Weak;

fn fixed(s: &str) -> [c_char; 128] {
    let mut result = [0; 128];
    for (target, byte) in result.iter_mut().zip(s.as_bytes().iter().take(127)) {
        *target = *byte as c_char;
    }
    result
}

fn section(s: &EditSection) -> exr_edit_section {
    exr_edit_section {
        id: s.id,
        page_width: s.page_width,
        page_height: s.page_height,
        margin_top: s.margin_top,
        margin_right: s.margin_right,
        margin_bottom: s.margin_bottom,
        margin_left: s.margin_left,
        header_distance: s.header_distance,
        footer_distance: s.footer_distance,
        landscape: s.landscape.into(),
        header_refs: s.header_refs.each_ref().map(|v| fixed(v)),
        footer_refs: s.footer_refs.each_ref().map(|v| fixed(v)),
    }
}

fn para_props(p: &EditParaProps) -> exr_edit_para_props {
    exr_edit_para_props {
        present: p.present,
        alignment: p.alignment as _,
        indent_left: p.indent_left,
        indent_right: p.indent_right,
        indent_first_line: p.indent_first_line,
        space_before: p.space_before,
        space_after: p.space_after,
        line: p.line,
        line_rule: p.line_rule as _,
        keep_next: p.keep_next.into(),
        keep_lines: p.keep_lines.into(),
        page_break_before: p.page_break_before.into(),
        numbering_id: p.numbering_id,
        numbering_level: p.numbering_level,
    }
}

#[derive(Default)]
struct Wire {
    arena: Arena,
    nested: HashMap<u64, *const exr_edit_block>,
}

impl Wire {
    fn run(&mut self, r: &EditRun) -> exr_edit_run {
        let p = &r.props;
        exr_edit_run {
            id: r.id,
            kind: r.kind as _,
            text: self.arena.string(&r.text),
            text_size: r.text.len(),
            props: exr_edit_run_props {
                present: p.present,
                font: fixed(&p.font),
                size_half_points: p.size_half_points,
                color_rgb: p.color_rgb,
                bold: p.bold.into(),
                italic: p.italic.into(),
            },
            opaque_xml: array_ptr(&r.opaque_xml).cast(),
            opaque_size: r.opaque_xml.len(),
        }
    }
    fn cell(&mut self, c: &EditCell) -> exr_edit_cell {
        let items = c.blocks.iter().map(|b| self.block(b)).collect();
        let blocks = self.arena.slice(items);
        for (i, b) in c.blocks.iter().enumerate() {
            self.nested.insert(b.id, blocks.wrapping_add(i));
        }
        exr_edit_cell {
            id: c.id,
            blocks,
            block_count: c.blocks.len(),
            unsupported: c.unsupported,
            opaque_xml: array_ptr(&c.opaque_xml).cast(),
            opaque_size: c.opaque_xml.len(),
            changed: c.changed,
        }
    }
    fn table(&mut self, t: &EditTable) -> *const exr_edit_table {
        let rows = t
            .rows
            .iter()
            .map(|row| {
                let items = row.cells.iter().map(|c| self.cell(c)).collect();
                exr_edit_row {
                    id: row.id,
                    cells: self.arena.slice(items),
                    cell_count: row.cells.len(),
                    opaque_xml: array_ptr(&row.opaque_xml).cast(),
                    opaque_size: row.opaque_xml.len(),
                    source_index: row.source_index,
                }
            })
            .collect();
        let table = exr_edit_table {
            rows: self.arena.slice(rows),
            row_count: t.rows.len(),
            column_count: t.column_count,
            width_twips: t.width_twips,
            borders: t.borders as _,
            changed: t.changed,
            column_widths: t.column_widths.as_deref().map_or(null(), array_ptr),
        };
        self.arena.slice(vec![table])
    }
    fn block(&mut self, b: &EditBlock) -> exr_edit_block {
        let runs = b.runs.iter().map(|r| self.run(r)).collect();
        let table = b.table.as_ref().map_or(null(), |t| self.table(t));
        let image = b.image.as_ref().map_or(null(), |i| {
            self.arena
                .slice(vec![exr_edit_image {
                    data: array_ptr(&i.data).cast(),
                    size: i.data.len(),
                    width_emu: i.width_emu,
                    height_emu: i.height_emu,
                    jpeg: (i.format == EditImageFormat::Jpeg).into(),
                    format: i.format as _,
                    anchor_run_id: i.anchor_run_id,
                    anchor_offset: i.anchor_offset,
                }])
                .cast_const()
        });
        exr_edit_block {
            id: b.id,
            section_id: b.section_id,
            kind: b.kind as _,
            props: para_props(&b.props),
            runs: self.arena.slice(runs),
            run_count: b.runs.len(),
            opaque_xml: array_ptr(&b.opaque_xml).cast(),
            opaque_size: b.opaque_xml.len(),
            table,
            image,
        }
    }
}

// The C model can keep an immutable block alive through undo history after
// removing it from the current sequence. Index by allocation identity, not
// ID, so undo can reuse the exact same nested arrays without retaining a
// single model object beyond the configured history lifetime.
struct View {
    owner: Weak<EditBlock>,
    root: Box<exr_edit_block>,
    wire: Wire,
}

impl View {
    fn new(owner: &Arc<EditBlock>) -> Self {
        let mut wire = Wire::default();
        let block = wire.block(owner);
        Self {
            owner: Arc::downgrade(owner),
            root: Box::new(block),
            wire,
        }
    }
}

#[derive(Default)]
pub(super) struct Views {
    blocks: RefCell<HashMap<*const EditBlock, View>>,
    sections: OnceCell<Vec<exr_edit_section>>,
    parts: OnceCell<(Arena, Vec<exr_edit_part>)>,
}

impl Views {
    pub(super) fn refresh(&mut self, package: bool) {
        if package {
            self.sections.take();
            self.parts.take();
        }
        self.blocks
            .get_mut()
            .retain(|_, v| v.owner.strong_count() != 0);
    }
    pub(super) fn size(&self) -> usize {
        let blocks = self.blocks.borrow();
        blocks.capacity() * size_of::<(*const EditBlock, View)>()
            + blocks
                .values()
                .map(|v| {
                    size_of::<exr_edit_block>()
                        + v.wire.arena.size()
                        + v.wire.nested.capacity() * size_of::<(u64, *const exr_edit_block)>()
                })
                .sum::<usize>()
            + self
                .sections
                .get()
                .map_or(0, |s| s.capacity() * size_of::<exr_edit_section>())
            + self.parts.get().map_or(0, |(a, p)| {
                a.size() + p.capacity() * size_of::<exr_edit_part>()
            })
    }
    pub(super) fn sections(&self, doc: &EditDocument) -> &[exr_edit_section] {
        self.sections.get_or_init(|| {
            let mut records: Vec<_> = doc.sections().iter().map(section).collect();
            // Native snapshot consumers compare complete section records,
            // including trailing C alignment padding, with memcmp.
            let end = std::mem::offset_of!(exr_edit_section, footer_refs)
                + size_of::<[[c_char; 128]; 3]>();
            for record in &mut records {
                // SAFETY: the final field ends at `end`. Only padding in
                // the stable vector allocation is initialized here.
                unsafe {
                    std::ptr::from_mut(record)
                        .cast::<u8>()
                        .add(end)
                        .write_bytes(0, size_of::<exr_edit_section>() - end);
                }
            }
            records
        })
    }
    pub(super) fn parts(&self, doc: &EditDocument) -> &[exr_edit_part] {
        &self
            .parts
            .get_or_init(|| {
                let mut arena = Arena::default();
                let parts = doc
                    .parts()
                    .iter()
                    .map(|p| exr_edit_part {
                        id: p.id,
                        name: arena.string(&p.name),
                        data: array_ptr(&p.data).cast(),
                        size: p.data.len(),
                    })
                    .collect();
                (arena, parts)
            })
            .1
    }
    pub(super) fn at(&self, doc: &EditDocument, index: usize) -> *const exr_edit_block {
        let Some(owner) = doc.snapshot_blocks().get(index) else {
            return null();
        };
        &*self
            .blocks
            .borrow_mut()
            .entry(Arc::as_ptr(owner))
            .or_insert_with(|| View::new(owner))
            .root
    }
    pub(super) fn find(&self, doc: &EditDocument, id: u64) -> *const exr_edit_block {
        for (i, b) in doc.snapshot_blocks().iter().enumerate() {
            if b.id == id {
                return self.at(doc, i);
            }
            if b.table.is_some() {
                let mut views = self.blocks.borrow_mut();
                let view = views.entry(Arc::as_ptr(b)).or_insert_with(|| View::new(b));
                if let Some(&ptr) = view.wire.nested.get(&id) {
                    return ptr;
                }
            }
        }
        null()
    }
    pub(super) fn position(
        &self,
        doc: &EditDocument,
        ptr: *const exr_edit_block,
    ) -> Result<(u64, usize, usize)> {
        // Check by identity without ever dereferencing a foreign or stale view.
        let views = self.blocks.borrow();
        let view = views
            .values()
            .find(|v| std::ptr::eq(&*v.root, ptr))
            .ok_or_else(|| Error::argument("Unknown image view"))?;
        let owner = view
            .owner
            .upgrade()
            .ok_or_else(|| Error::argument("Expired image view"))?;
        doc.image_position(&owner)
    }
    pub(super) fn note(&self, doc: &EditDocument, index: usize) -> Result<exr_edit_footnote> {
        let f = doc.footnote_at(index)?;
        let ptr = self.find(doc, f.paragraph_id);
        // SAFETY: find returned the current immutable paragraph view. Its
        // run array and strings stay pinned in this block's arena.
        let run = unsafe {
            let block = input(ptr)?;
            slice(block.runs, block.run_count, Limits::MAX_NODES)?.get(f.run_index)
        }
        .ok_or_else(|| Error::format("Invalid footnote reference"))?;
        Ok(exr_edit_footnote {
            id: f.id,
            paragraph_id: f.paragraph_id,
            run_index: f.run_index,
            number: f.number,
            text: run.text,
            text_size: run.text_size,
        })
    }
}
