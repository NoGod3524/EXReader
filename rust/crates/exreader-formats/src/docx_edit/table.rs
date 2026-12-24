// SPDX-License-Identifier: MIT

//! Editable DOCX table operations, decoding, and lossless writer mirroring
//! `src/docx_edit_table.c`.

use exreader_core::error::{Error, Result};

use super::model::{cell_can_split, is_valid_edit_utf8};
use super::xml_util::{
    AttrEdit, SourceXml, is_word, wa, write_paragraph, xml_attrs, xml_child, xml_end, xml_integer,
    xml_locate, xml_raw, xml_start,
};
use super::{
    CELL_PATCHED, CELL_REPLACED, CELL_VMERGE_CONTINUE, CELL_VMERGE_START, EDIT_CELL_MERGED,
    EDIT_CELL_NESTED, EDIT_CELL_OPAQUE, EDIT_CELL_SHADING, EditBlock, EditBlockKind, EditBorders,
    EditCell, EditDocument, EditParaProps, EditRow, EditRun, EditRunKind, EditTable, EditTx,
};

fn has_vertical_merge(row: &EditRow, continuation_only: bool) -> bool {
    let mask = if continuation_only {
        CELL_VMERGE_CONTINUE
    } else {
        CELL_VMERGE_START | CELL_VMERGE_CONTINUE
    };
    row.cells
        .iter()
        .any(|c| (c.unsupported & EDIT_CELL_MERGED) != 0 && (c.changed & mask) != 0)
}

impl EditDocument {
    fn table_block_clone(&mut self, table_id: u64) -> Result<EditBlock> {
        self.ready()?;
        let Some(b) = self.find_block(table_id) else {
            return Err(self.fail(Error::argument("Table ID not found")));
        };
        if b.kind != EditBlockKind::Table {
            return Err(self.fail(Error::argument("Block is not a table")));
        }
        if b.table.is_none() {
            return Err(self.fail(Error::unsupported("Opaque legacy table is read-only")));
        }
        Ok(b.clone())
    }

    fn find_cell(&self, table_id: u64, row: usize, col: usize) -> Option<&EditCell> {
        let b = self.find_block(table_id)?;
        let t = b.table.as_ref()?;
        t.rows.get(row)?.cells.get(col)
    }

    /// Insert a blank row after `after_row_index` (`None` inserts before row 0,
    /// mirroring `SIZE_MAX` in `exr_edit_table_insert_row`).
    pub fn table_insert_row(
        &mut self,
        table_id: u64,
        after_row_index: Option<usize>,
    ) -> Result<()> {
        let mut blk = self.table_block_clone(table_id)?;
        let table = blk.table.as_mut().unwrap();
        let at = match after_row_index {
            None => 0,
            Some(idx) => {
                if idx >= table.rows.len() {
                    return Err(self.fail(Error::argument("Row index out of range")));
                }
                idx + 1
            }
        };
        if at < table.rows.len() && has_vertical_merge(&table.rows[at], true) {
            return Err(self.fail(Error::unsupported("Cannot split a vertical merge chain")));
        }
        let template_row = &table.rows[after_row_index.unwrap_or(0)];
        let mut p_template = EditBlock::default_paragraph();
        for c in &template_row.cells {
            if c.unsupported == 0
                && let Some(first) = c.blocks.first()
                && first.kind == EditBlockKind::Paragraph
            {
                p_template.props = first.props.clone();
                p_template.opaque_xml.clone_from(&first.opaque_xml);
                break;
            }
        }
        if p_template.opaque_xml.is_empty() {
            for c in &template_row.cells {
                if let Some(first) = c.blocks.first()
                    && first.kind == EditBlockKind::Paragraph
                {
                    p_template.props = first.props.clone();
                    p_template.opaque_xml.clone_from(&first.opaque_xml);
                    break;
                }
            }
        }
        let mut cells = Vec::with_capacity(table.column_count);
        for _ in 0..table.column_count {
            cells.push(EditCell {
                id: 0,
                blocks: vec![p_template.clone()],
                unsupported: 0,
                opaque_xml: Vec::new(),
                changed: CELL_REPLACED,
            });
        }
        table.rows.insert(
            at,
            EditRow {
                id: 0,
                cells,
                opaque_xml: Vec::new(),
                source_index: 0,
            },
        );
        self.replace_top_block(table_id, Some(blk))
    }

    /// Delete physical row `row_index` (`exr_edit_table_delete_row`).
    pub fn table_delete_row(&mut self, table_id: u64, row_index: usize) -> Result<()> {
        let mut blk = self.table_block_clone(table_id)?;
        let table = blk.table.as_mut().unwrap();
        if row_index >= table.rows.len() || table.rows.len() == 1 {
            return Err(self.fail(Error::argument("Cannot delete row")));
        }
        if has_vertical_merge(&table.rows[row_index], false)
            || (row_index + 1 < table.rows.len()
                && has_vertical_merge(&table.rows[row_index + 1], true))
        {
            return Err(self.fail(Error::unsupported(
                "Cannot delete row inside a vertical merge chain",
            )));
        }
        table.rows.remove(row_index);
        self.replace_top_block(table_id, Some(blk))
    }

    /// Replace an editable cell's content with text runs (`exr_edit_table_set_cell_text`).
    pub fn table_set_cell_text(
        &mut self,
        table_id: u64,
        row: usize,
        col: usize,
        runs: &[EditRun],
    ) -> Result<()> {
        let mut blk = self.table_block_clone(table_id)?;
        let table = blk.table.as_mut().unwrap();
        let Some(r) = table.rows.get_mut(row) else {
            return Err(self.fail(Error::argument("Row index out of range")));
        };
        let Some(cell) = r.cells.get_mut(col) else {
            return Err(self.fail(Error::argument("Column index out of range")));
        };
        if cell.unsupported != 0 {
            return Err(self.fail(Error::unsupported(
                "Protected table cell cannot be replaced",
            )));
        }
        let mut clean_runs = Vec::with_capacity(runs.len());
        for run in runs {
            if run.kind != EditRunKind::Text || !is_valid_edit_utf8(&run.text) {
                return Err(self.fail(Error::argument("Cell runs must be valid TEXT runs")));
            }
            clean_runs.push(EditRun {
                id: 0,
                kind: EditRunKind::Text,
                text: run.text.clone(),
                props: run.props.clone(),
                opaque_xml: Vec::new(),
            });
        }
        let mut p = cell
            .blocks
            .first()
            .cloned()
            .unwrap_or_else(EditBlock::default_paragraph);
        p.kind = EditBlockKind::Paragraph;
        p.runs = clean_runs;
        p.table = None;
        p.image = None;
        cell.blocks = vec![p];
        cell.changed = CELL_REPLACED;
        self.replace_top_block(table_id, Some(blk))
    }

    /// Set table width in positive twips (`exr_edit_table_set_width`).
    pub fn table_set_width(&mut self, table_id: u64, twips: i32) -> Result<()> {
        let mut blk = self.table_block_clone(table_id)?;
        if twips <= 0 {
            return Err(self.fail(Error::argument("Table width must be positive")));
        }
        let table = blk.table.as_mut().unwrap();
        table.width_twips = twips;
        table.changed |= 1;
        self.replace_top_block(table_id, Some(blk))
    }

    /// Count all modelled blocks in a cell (`exr_edit_table_cell_block_count`).
    pub fn table_cell_block_count(&self, table_id: u64, row: usize, col: usize) -> usize {
        self.find_cell(table_id, row, col)
            .map_or(0, |c| c.blocks.len())
    }

    /// Borrow one modelled block in a cell (`exr_edit_table_cell_block_at`).
    pub fn table_cell_block_at(
        &self,
        table_id: u64,
        row: usize,
        col: usize,
        index: usize,
    ) -> Option<&EditBlock> {
        self.find_cell(table_id, row, col)?.blocks.get(index)
    }

    /// Borrow an editable paragraph in a cell (`exr_edit_table_cell_paragraph`).
    pub fn table_cell_paragraph(
        &self,
        table_id: u64,
        row: usize,
        col: usize,
        index: usize,
    ) -> Option<&EditBlock> {
        let cell = self.find_cell(table_id, row, col)?;
        if !cell_can_split(cell) {
            return None;
        }
        cell.blocks
            .iter()
            .filter(|b| b.kind == EditBlockKind::Paragraph)
            .nth(index)
    }

    /// Set a single grid column's width in positive twips inside an active transaction,
    /// updating table width to the sum of all columns (`exr_edit_table_set_column_width`).
    pub fn table_set_column_width(
        &mut self,
        tx: Option<&EditTx>,
        table_id: u64,
        column: usize,
        width_twips: i32,
    ) -> Result<()> {
        self.tx_ready(tx)?;
        let mut blk = self.table_block_clone(table_id)?;
        let table = blk.table.as_mut().unwrap();
        if column >= table.column_count || width_twips <= 0 {
            return Err(self.fail(Error::argument("Invalid column index or width")));
        }
        let mut widths = Vec::with_capacity(table.column_count);
        let mut sum = 0i64;
        for i in 0..table.column_count {
            let w = if i == column {
                width_twips
            } else if let Some(existing) = table.column_widths.as_ref() {
                existing[i]
            } else {
                table.width_twips / i32::try_from(table.column_count).unwrap_or(1)
            };
            sum += i64::from(w);
            widths.push(w);
        }
        if sum > i64::from(i32::MAX) {
            return Err(self.fail(Error::limit("Table width exceeds i32::MAX")));
        }
        table.column_widths = Some(widths);
        table.width_twips = sum as i32;
        table.changed |= 5;
        self.replace_top_block(table_id, Some(blk))
    }

    /// Set table border style (`exr_edit_table_set_borders`).
    pub fn table_set_borders(&mut self, table_id: u64, spec: EditBorders) -> Result<()> {
        let mut blk = self.table_block_clone(table_id)?;
        let table = blk.table.as_mut().unwrap();
        table.borders = spec;
        table.changed |= 2;
        self.replace_top_block(table_id, Some(blk))
    }

    /// Delete a table block (`exr_edit_delete_table`).
    pub fn delete_table(&mut self, table_id: u64) -> Result<()> {
        self.ready()?;
        let Some(blk) = self.find_block(table_id) else {
            return Err(self.fail(Error::argument("Table ID not found")));
        };
        if blk.kind != EditBlockKind::Table {
            return Err(self.fail(Error::argument("Block is not a table")));
        }
        self.replace_top_block(table_id, None)
    }
}

pub(crate) fn decode_table(x: &SourceXml, n: usize) -> Option<EditTable> {
    let tree = x.tree.as_ref()?;
    let pr = xml_child(x, Some(n), "tblPr");
    let grid = xml_child(x, Some(n), "tblGrid");
    let mut table = EditTable {
        rows: Vec::new(),
        column_count: 0,
        width_twips: 0,
        borders: EditBorders::None,
        changed: 0,
        column_widths: None,
    };
    if let Some(w_node) = xml_child(x, pr, "tblW")
        && let Some(val) = xml_integer(wa(&tree.nodes[w_node], "w"))
        && val >= 0
        && wa(&tree.nodes[w_node], "type") == Some("dxa")
    {
        table.width_twips = val;
    }
    if let Some(top) = xml_child(x, xml_child(x, pr, "tblBorders"), "top") {
        table.borders = match wa(&tree.nodes[top], "val") {
            Some("double") => EditBorders::Double,
            Some("single") => EditBorders::Single,
            _ => EditBorders::None,
        };
    }
    if let Some(g) = grid {
        let mut ci = tree.nodes[g].first_child;
        while let Some(i) = ci {
            if is_word(&tree.nodes[i], "gridCol") {
                table.column_count += 1;
            }
            ci = tree.nodes[i].next_sibling;
        }
    }
    let mut ri = tree.nodes[n].first_child;
    while let Some(i) = ri {
        if !is_word(&tree.nodes[i], "tr") {
            ri = tree.nodes[i].next_sibling;
            continue;
        }
        let sp_r = x.spans[i];
        let mut row = EditRow {
            id: 0,
            cells: Vec::new(),
            opaque_xml: x.bytes[sp_r.start..sp_r.end].to_vec(),
            source_index: i + 1,
        };
        let mut columns = 0usize;
        let mut ci = tree.nodes[i].first_child;
        while let Some(j) = ci {
            if !is_word(&tree.nodes[j], "tc") {
                ci = tree.nodes[j].next_sibling;
                continue;
            }
            let sp_c = x.spans[j];
            let tc_pr = xml_child(x, Some(j), "tcPr");
            let mut cell = EditCell {
                id: 0,
                blocks: Vec::new(),
                unsupported: 0,
                opaque_xml: x.bytes[sp_c.start..sp_c.end].to_vec(),
                changed: 0,
            };
            let mut span = 1usize;
            if let Some(gs) = xml_child(x, tc_pr, "gridSpan")
                && let Some(v) = xml_integer(wa(&tree.nodes[gs], "val"))
                && v > 0
            {
                span = v as usize;
                if span > 1 {
                    cell.unsupported |= EDIT_CELL_MERGED;
                }
            }
            columns += span;
            if let Some(vm) = xml_child(x, tc_pr, "vMerge") {
                cell.unsupported |= EDIT_CELL_MERGED;
                if wa(&tree.nodes[vm], "val") == Some("restart") {
                    cell.changed |= CELL_VMERGE_START;
                } else {
                    cell.changed |= CELL_VMERGE_CONTINUE;
                }
            }
            if xml_child(x, tc_pr, "hMerge").is_some() {
                cell.unsupported |= EDIT_CELL_MERGED;
            }
            if xml_child(x, tc_pr, "shd").is_some() {
                cell.unsupported |= EDIT_CELL_SHADING;
            }
            let mut ki = tree.nodes[j].first_child;
            while let Some(k) = ki {
                let cn = &tree.nodes[k];
                if cn.name.is_none() || Some(k) == tc_pr {
                    ki = cn.next_sibling;
                    continue;
                }
                let sp_k = x.spans[k];
                let raw_k = x.bytes[sp_k.start..sp_k.end].to_vec();
                if is_word(cn, "p") {
                    let props = super::xml_util::decode_para_props(x, xml_child(x, Some(k), "pPr"));
                    let runs = super::xml_util::decode_runs(x, k);
                    if runs
                        .iter()
                        .any(|r| r.kind == EditRunKind::OpaqueRun && r.opaque_xml.contains(&b'<'))
                    {
                        cell.unsupported |= EDIT_CELL_OPAQUE;
                    }
                    cell.blocks.push(EditBlock {
                        id: 0,
                        section_id: 0,
                        kind: EditBlockKind::Paragraph,
                        props,
                        runs,
                        opaque_xml: raw_k,
                        table: None,
                        image: None,
                    });
                } else {
                    cell.unsupported |= EDIT_CELL_OPAQUE;
                    if is_word(cn, "tbl") {
                        cell.unsupported |= EDIT_CELL_NESTED;
                    }
                    cell.blocks.push(EditBlock {
                        id: 0,
                        section_id: 0,
                        kind: EditBlockKind::OpaqueBlock,
                        props: EditParaProps::default(),
                        runs: Vec::new(),
                        opaque_xml: raw_k,
                        table: None,
                        image: None,
                    });
                }
                ki = cn.next_sibling;
            }
            if cell.blocks.len() > 1 {
                cell.unsupported |= EDIT_CELL_OPAQUE;
            }
            row.cells.push(cell);
            ci = tree.nodes[j].next_sibling;
        }
        if row.cells.is_empty() {
            return None;
        }
        if columns > table.column_count {
            table.column_count = columns;
        }
        table.rows.push(row);
        ri = tree.nodes[i].next_sibling;
    }
    if table.rows.is_empty() || table.column_count > 16_384 {
        return None;
    }
    if let Some(g) = grid {
        let mut widths = vec![
            table.width_twips / i32::try_from(table.column_count).unwrap_or(1);
            table.column_count
        ];
        let mut col = 0usize;
        let mut ci = tree.nodes[g].first_child;
        while let Some(i) = ci {
            if is_word(&tree.nodes[i], "gridCol") {
                if let Some(v) = xml_integer(wa(&tree.nodes[i], "w"))
                    && v >= 0
                    && col < widths.len()
                {
                    widths[col] = v;
                }
                col += 1;
            }
            ci = tree.nodes[i].next_sibling;
        }
        table.column_widths = Some(widths);
    }
    Some(table)
}

fn cell_has_footnotes(x: &SourceXml, c: &EditCell) -> bool {
    if !x.footnotes_changed {
        return false;
    }
    c.blocks
        .iter()
        .any(|b| b.runs.iter().any(|r| r.kind == EditRunKind::Footnote))
}

fn cell_block_write(out: &mut Vec<u8>, x: &SourceXml, p: &EditBlock) -> Result<()> {
    if p.kind == EditBlockKind::Paragraph {
        write_paragraph(out, x, p, None, None)
    } else {
        out.extend_from_slice(&p.opaque_xml);
        Ok(())
    }
}

fn cell_write(out: &mut Vec<u8>, x: &SourceXml, c: &EditCell, n: usize) -> Result<()> {
    let pr = xml_child(x, Some(n), "tcPr");
    xml_start(out, x, Some(n), "tc");
    if (c.changed & CELL_PATCHED) != 0
        || ((c.changed & CELL_REPLACED) == 0 && cell_has_footnotes(x, c))
    {
        if let Some(tree) = x.tree.as_ref() {
            let mut at = x.spans[n].open;
            let mut j = 0usize;
            let mut ci = tree.nodes[n].first_child;
            while let Some(i) = ci {
                if tree.nodes[i].name.is_some() {
                    out.extend_from_slice(&x.bytes[at..x.spans[i].start]);
                    if Some(i) == pr {
                        xml_raw(out, x, Some(i));
                    } else if j < c.blocks.len() {
                        cell_block_write(out, x, &c.blocks[j])?;
                        j += 1;
                    }
                    at = x.spans[i].end;
                }
                ci = tree.nodes[i].next_sibling;
            }
            out.extend_from_slice(&x.bytes[at..x.spans[n].close]);
        }
    } else {
        xml_raw(out, x, pr);
        for b in &c.blocks {
            cell_block_write(out, x, b)?;
        }
    }
    xml_end(out, x, Some(n), "tc");
    Ok(())
}

fn row_node(x: &SourceXml, r: &EditRow, parent: Option<usize>) -> Option<usize> {
    if r.source_index != 0
        && let Some(tree) = x.tree.as_ref()
    {
        let n = r.source_index - 1;
        if n < tree.nodes.len() && tree.nodes[n].parent == parent && is_word(&tree.nodes[n], "tr") {
            let sp = x.spans[n];
            if sp.end.saturating_sub(sp.start) == r.opaque_xml.len()
                && x.bytes[sp.start..sp.end] == r.opaque_xml[..]
            {
                return Some(n);
            }
        }
    }
    xml_locate(x, &r.opaque_xml, "tr", parent)
}

fn row_write(out: &mut Vec<u8>, x: &SourceXml, row: &EditRow, parent: Option<usize>) -> Result<()> {
    let node_opt = row_node(x, row, parent);
    let changed = node_opt.is_none()
        || row.cells.iter().any(|cell| {
            (cell.changed & (CELL_REPLACED | CELL_PATCHED)) != 0 || cell_has_footnotes(x, cell)
        });
    if !changed {
        xml_raw(out, x, node_opt);
        return Ok(());
    }
    xml_start(out, x, node_opt, "tr");
    if let (Some(node), Some(tree)) = (node_opt, x.tree.as_ref()) {
        let mut at = x.spans[node].open;
        let mut ci_idx = 0usize;
        let mut child = tree.nodes[node].first_child;
        while let Some(idx) = child {
            if tree.nodes[idx].name.is_some() {
                out.extend_from_slice(&x.bytes[at..x.spans[idx].start]);
                if is_word(&tree.nodes[idx], "tc") {
                    let cell = &row.cells[ci_idx];
                    ci_idx += 1;
                    if (cell.changed & (CELL_REPLACED | CELL_PATCHED)) == 0
                        && !cell_has_footnotes(x, cell)
                    {
                        xml_raw(out, x, Some(idx));
                    } else {
                        cell_write(out, x, cell, idx)?;
                    }
                } else {
                    xml_raw(out, x, Some(idx));
                }
                at = x.spans[idx].end;
            }
            child = tree.nodes[idx].next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[node].close]);
    } else {
        for cell in &row.cells {
            xml_start(out, x, None, "tc");
            if cell.blocks.is_empty() {
                let empty = EditBlock::default_paragraph();
                write_paragraph(out, x, &empty, None, None)?;
            } else {
                for blk in &cell.blocks {
                    write_paragraph(out, x, blk, None, None)?;
                }
            }
            xml_end(out, x, None, "tc");
        }
    }
    xml_end(out, x, node_opt, "tr");
    Ok(())
}

fn table_prop(out: &mut Vec<u8>, x: &SourceXml, t: &EditTable, n: Option<usize>, borders: bool) {
    const EDGES: [&str; 6] = ["top", "left", "bottom", "right", "insideH", "insideV"];
    if !borders {
        let num = t.width_twips.to_string();
        let ty = if t.width_twips != 0 { "dxa" } else { "auto" };
        xml_attrs(
            out,
            x,
            n,
            "tblW",
            &[
                AttrEdit {
                    key: "w",
                    value: Some(&num),
                },
                AttrEdit {
                    key: "type",
                    value: Some(ty),
                },
            ],
        );
        return;
    }
    let val = match t.borders {
        EditBorders::Double => "double",
        EditBorders::Single => "single",
        EditBorders::None => "nil",
    };
    xml_start(out, x, n, "tblBorders");
    for edge in EDGES {
        xml_attrs(
            out,
            x,
            xml_child(x, n, edge),
            edge,
            &[
                AttrEdit {
                    key: "val",
                    value: Some(val),
                },
                AttrEdit {
                    key: "sz",
                    value: Some("8"),
                },
                AttrEdit {
                    key: "color",
                    value: Some("auto"),
                },
            ],
        );
    }
    xml_end(out, x, n, "tblBorders");
}

fn table_rank(n: &exreader_core::document::DocNode) -> isize {
    const TAGS: [&str; 18] = [
        "tblStyle",
        "tblpPr",
        "tblOverlap",
        "bidiVisual",
        "tblStyleRowBandSize",
        "tblStyleColBandSize",
        "tblW",
        "jc",
        "tblCellSpacing",
        "tblInd",
        "tblBorders",
        "shd",
        "tblLayout",
        "tblCellMar",
        "tblLook",
        "tblCaption",
        "tblDescription",
        "tblPrChange",
    ];
    TAGS.iter()
        .position(|t| is_word(n, t))
        .map_or(-1, usize::cast_signed)
}

fn table_pr(out: &mut Vec<u8>, x: &SourceXml, t: &EditTable, n: Option<usize>) {
    if n.is_some() && t.changed == 0 {
        xml_raw(out, x, n);
        return;
    }
    let wanted = if n.is_none() { 3u32 } else { t.changed };
    let missing_w = xml_child(x, n, "tblW").is_none();
    let missing_b = xml_child(x, n, "tblBorders").is_none();
    let mut seen = 0u32;
    xml_start(out, x, n, "tblPr");
    if let (Some(node), Some(tree)) = (n, x.tree.as_ref()) {
        let mut at = x.spans[node].open;
        let mut i = tree.nodes[node].first_child;
        while let Some(idx) = i {
            let cn = &tree.nodes[idx];
            if cn.name.is_some() {
                let bit = if is_word(cn, "tblW") {
                    1u32
                } else if is_word(cn, "tblBorders") {
                    2u32
                } else {
                    0u32
                };
                out.extend_from_slice(&x.bytes[at..x.spans[idx].start]);
                if (wanted & 1) != 0 && (seen & 1) == 0 && missing_w && table_rank(cn) > 6 {
                    table_prop(out, x, t, None, false);
                    seen |= 1;
                }
                if (wanted & 2) != 0 && (seen & 2) == 0 && missing_b && table_rank(cn) > 10 {
                    table_prop(out, x, t, None, true);
                    seen |= 2;
                }
                if bit != 0 && (t.changed & bit) != 0 {
                    table_prop(out, x, t, Some(idx), bit == 2);
                } else {
                    xml_raw(out, x, Some(idx));
                }
                seen |= bit;
                at = x.spans[idx].end;
            }
            i = cn.next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[node].close]);
    }
    if (seen & 1) == 0 && (wanted & 1) != 0 {
        table_prop(out, x, t, None, false);
    }
    if (seen & 2) == 0 && (wanted & 2) != 0 {
        table_prop(out, x, t, None, true);
    }
    xml_end(out, x, n, "tblPr");
}

fn grid_col(out: &mut Vec<u8>, x: &SourceXml, t: &EditTable, n: Option<usize>, col: usize) {
    let val = if let Some(ws) = t.column_widths.as_ref() {
        ws[col]
    } else {
        t.width_twips / i32::try_from(t.column_count).unwrap_or(1)
    };
    let s = val.to_string();
    xml_attrs(
        out,
        x,
        n,
        "gridCol",
        &[AttrEdit {
            key: "w",
            value: Some(&s),
        }],
    );
}

fn table_grid(out: &mut Vec<u8>, x: &SourceXml, t: &EditTable, n: Option<usize>) {
    if n.is_some() && (t.changed & 4) == 0 {
        xml_raw(out, x, n);
        return;
    }
    let mut col = 0usize;
    xml_start(out, x, n, "tblGrid");
    if let (Some(node), Some(tree)) = (n, x.tree.as_ref()) {
        let mut at = x.spans[node].open;
        let mut i = tree.nodes[node].first_child;
        while let Some(idx) = i {
            let cn = &tree.nodes[idx];
            if cn.name.is_some() {
                out.extend_from_slice(&x.bytes[at..x.spans[idx].start]);
                if is_word(cn, "gridCol") {
                    grid_col(out, x, t, Some(idx), col);
                    col += 1;
                } else {
                    xml_raw(out, x, Some(idx));
                }
                at = x.spans[idx].end;
            }
            i = cn.next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[node].close]);
    }
    while col < t.column_count {
        grid_col(out, x, t, None, col);
        col += 1;
    }
    xml_end(out, x, n, "tblGrid");
}

pub(crate) fn write_table(out: &mut Vec<u8>, x: &SourceXml, block: &EditBlock) -> Result<()> {
    let Some(t) = block.table.as_ref() else {
        out.extend_from_slice(&block.opaque_xml);
        return Ok(());
    };
    let n = xml_locate(x, &block.opaque_xml, "tbl", None);
    if let (Some(node), Some(tree)) = (n, x.tree.as_ref())
        && t.changed == 0
    {
        let mut count = 0usize;
        let mut same = true;
        let mut i = tree.nodes[node].first_child;
        while let Some(idx) = i {
            if is_word(&tree.nodes[idx], "tr") {
                if count >= t.rows.len() || row_node(x, &t.rows[count], n) != Some(idx) {
                    same = false;
                    break;
                }
                if t.rows[count].cells.iter().any(|c| {
                    (c.changed & (CELL_REPLACED | CELL_PATCHED)) != 0 || cell_has_footnotes(x, c)
                }) {
                    same = false;
                    break;
                }
                count += 1;
            }
            i = tree.nodes[idx].next_sibling;
        }
        if same && count == t.rows.len() {
            xml_raw(out, x, n);
            return Ok(());
        }
    }
    let pr = xml_child(x, n, "tblPr");
    let grid = xml_child(x, n, "tblGrid");
    xml_start(out, x, n, "tbl");
    table_pr(out, x, t, pr);
    table_grid(out, x, t, grid);
    if let (Some(node), Some(tree)) = (n, x.tree.as_ref()) {
        let mut at = x.spans[node].open;
        let mut ri = 0usize;
        let mut i = tree.nodes[node].first_child;
        while let Some(idx) = i {
            let cn = &tree.nodes[idx];
            if cn.name.is_some() {
                out.extend_from_slice(&x.bytes[at..x.spans[idx].start]);
                if is_word(cn, "tr") {
                    while ri < t.rows.len() && row_node(x, &t.rows[ri], n).is_none() {
                        row_write(out, x, &t.rows[ri], n)?;
                        ri += 1;
                    }
                    if ri < t.rows.len() && row_node(x, &t.rows[ri], n) == Some(idx) {
                        row_write(out, x, &t.rows[ri], n)?;
                        ri += 1;
                        while ri < t.rows.len() && row_node(x, &t.rows[ri], n).is_none() {
                            row_write(out, x, &t.rows[ri], n)?;
                            ri += 1;
                        }
                    }
                } else if Some(idx) != pr && Some(idx) != grid {
                    xml_raw(out, x, Some(idx));
                }
                at = x.spans[idx].end;
            }
            i = cn.next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[node].close]);
        while ri < t.rows.len() {
            row_write(out, x, &t.rows[ri], n)?;
            ri += 1;
        }
    } else {
        for r in &t.rows {
            row_write(out, x, r, None)?;
        }
    }
    xml_end(out, x, n, "tbl");
    Ok(())
}

impl EditBlock {
    pub(crate) fn default_paragraph() -> Self {
        Self {
            id: 0,
            section_id: 0,
            kind: EditBlockKind::Paragraph,
            props: EditParaProps::default(),
            runs: Vec::new(),
            opaque_xml: Vec::new(),
            table: None,
            image: None,
        }
    }
}
