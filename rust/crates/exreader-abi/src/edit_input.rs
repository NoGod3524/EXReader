// SPDX-License-Identifier: MIT
//! Checked C seeds. Nothing from a borrowed input survives the command.

use super::*;

pub(super) fn flag(value: u32) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::argument("Expected an editing boolean")),
    }
}

fn fixed(field: &[c_char; 128]) -> Result<String> {
    let end = field
        .iter()
        .position(|&v| v == 0)
        .ok_or_else(|| Error::argument("Missing string terminator"))?;
    String::from_utf8(field[..end].iter().map(|&x| x as u8).collect())
        .map_err(|_| Error::argument("Invalid editing string"))
}

pub(super) unsafe fn edit_text(data: *const c_char, size: usize) -> Result<String> {
    // SAFETY: length-delimited bytes may come from an existing borrowed run.
    let data = unsafe { slice(data.cast::<u8>(), size, Limits::MAX_INPUT as usize) }?;
    std::str::from_utf8(data)
        .map(str::to_owned)
        .map_err(|_| Error::argument("Invalid editing UTF-8"))
}

pub(super) unsafe fn read_options(options: *const exr_edit_options) -> Result<Option<EditOptions>> {
    if options.is_null() {
        return Ok(None);
    }
    Ok(Some(EditOptions {
        // SAFETY: caller supplies a readable options record.
        undo_depth: unsafe { input(options) }?.undo_depth,
    }))
}

pub(super) fn run_props(p: &exr_edit_run_props) -> Result<EditRunProps> {
    Ok(EditRunProps {
        present: p.present,
        font: fixed(&p.font)?,
        size_half_points: p.size_half_points,
        color_rgb: p.color_rgb,
        bold: flag(p.bold)?,
        italic: flag(p.italic)?,
    })
}

pub(super) fn para_props(p: &exr_edit_para_props) -> Result<EditParaProps> {
    let alignment = match p.alignment {
        EXR_EDIT_LEFT => EditAlignment::Left,
        EXR_EDIT_CENTER => EditAlignment::Center,
        EXR_EDIT_RIGHT => EditAlignment::Right,
        EXR_EDIT_JUSTIFY => EditAlignment::Justify,
        _ => return Err(Error::argument("Invalid paragraph alignment")),
    };
    let line_rule = match p.line_rule {
        EXR_EDIT_LINE_AUTO => EditLineRule::Auto,
        EXR_EDIT_LINE_EXACT => EditLineRule::Exact,
        EXR_EDIT_LINE_AT_LEAST => EditLineRule::AtLeast,
        _ => return Err(Error::argument("Invalid line height rule")),
    };
    Ok(EditParaProps {
        present: p.present,
        alignment,
        indent_left: p.indent_left,
        indent_right: p.indent_right,
        indent_first_line: p.indent_first_line,
        space_before: p.space_before,
        space_after: p.space_after,
        line: p.line,
        line_rule,
        keep_next: flag(p.keep_next)?,
        keep_lines: flag(p.keep_lines)?,
        page_break_before: flag(p.page_break_before)?,
        numbering_id: p.numbering_id,
        numbering_level: p.numbering_level,
    })
}

pub(super) fn borders(value: exr_edit_borders) -> Result<EditBorders> {
    match value {
        EXR_EDIT_BORDER_NONE => Ok(EditBorders::None),
        EXR_EDIT_BORDER_SINGLE => Ok(EditBorders::Single),
        EXR_EDIT_BORDER_DOUBLE => Ok(EditBorders::Double),
        _ => Err(Error::argument("Invalid table border style")),
    }
}

fn section(s: &exr_edit_section) -> Result<EditSection> {
    let refs = |f: &[[c_char; 128]; 3]| -> Result<[String; 3]> {
        Ok([fixed(&f[0])?, fixed(&f[1])?, fixed(&f[2])?])
    };
    Ok(EditSection {
        id: s.id,
        page_width: s.page_width,
        page_height: s.page_height,
        margin_top: s.margin_top,
        margin_right: s.margin_right,
        margin_bottom: s.margin_bottom,
        margin_left: s.margin_left,
        header_distance: s.header_distance,
        footer_distance: s.footer_distance,
        landscape: flag(s.landscape)?,
        header_refs: refs(&s.header_refs)?,
        footer_refs: refs(&s.footer_refs)?,
    })
}

/// Bound the sum of nested arrays and repeated byte ranges, including aliases.
pub(super) struct Seed {
    records: usize,
    bytes: usize,
}

impl Seed {
    pub(super) fn new() -> Self {
        Self {
            records: Limits::MAX_NODES,
            bytes: Limits::MAX_INPUT as usize,
        }
    }

    unsafe fn array<'a, T>(&mut self, p: *const T, n: usize) -> Result<&'a [T]> {
        self.records = self
            .records
            .checked_sub(n)
            .ok_or_else(|| Error::limit("Editing record budget exceeded"))?;
        // SAFETY: the host supplies n contiguous readable records.
        unsafe { slice(p, n, Limits::MAX_NODES) }
    }
    unsafe fn blob<'a>(&mut self, p: *const c_void, n: usize) -> Result<&'a [u8]> {
        self.bytes = self
            .bytes
            .checked_sub(n)
            .ok_or_else(|| Error::limit("Editing byte budget exceeded"))?;
        // SAFETY: caller guarantees this readable range during seed conversion.
        unsafe { bytes(p, n) }
    }
    pub(super) unsafe fn runs(&mut self, p: *const exr_edit_run, n: usize) -> Result<Vec<EditRun>> {
        // SAFETY: all nested records and byte spans are host inputs, copied now.
        unsafe {
            self.array(p, n)?
                .iter()
                .map(|r| {
                    let kind = match r.kind {
                        EXR_EDIT_TEXT => EditRunKind::Text,
                        EXR_EDIT_OPAQUE_RUN => EditRunKind::OpaqueRun,
                        EXR_EDIT_FOOTNOTE => EditRunKind::Footnote,
                        _ => return Err(Error::argument("Invalid run type")),
                    };
                    let raw = self.blob(r.text.cast(), r.text_size)?;
                    let text = std::str::from_utf8(raw)
                        .map_err(|_| Error::argument("Invalid UTF-8 run"))?
                        .to_owned();
                    Ok(EditRun {
                        id: r.id,
                        kind,
                        text,
                        props: run_props(&r.props)?,
                        opaque_xml: self.blob(r.opaque_xml, r.opaque_size)?.to_vec(),
                    })
                })
                .collect()
        }
    }
    unsafe fn image(&mut self, v: &exr_edit_image) -> Result<EditImage> {
        let jpeg = flag(v.jpeg)?;
        let format = match v.format {
            0 if jpeg => EditImageFormat::Jpeg,
            0 | 1 => EditImageFormat::Png,
            2 => EditImageFormat::Jpeg,
            3 => EditImageFormat::Gif,
            4 => EditImageFormat::Bmp,
            _ => return Err(Error::argument("Unknown image format")),
        };
        Ok(EditImage {
            // SAFETY: image bytes live through this copy.
            data: Arc::from(unsafe { self.blob(v.data, v.size) }?),
            width_emu: v.width_emu,
            height_emu: v.height_emu,
            format,
            anchor_run_id: v.anchor_run_id,
            anchor_offset: v.anchor_offset,
        })
    }
    unsafe fn table(&mut self, t: &exr_edit_table) -> Result<EditTable> {
        if !(1..=16384).contains(&t.column_count) {
            return Err(Error::argument("Invalid table grid"));
        }
        // SAFETY: table, row and cell input arrays are live for this call.
        // Nested tables must use an opaque cell, which also prevents cycles.
        unsafe {
            let column_widths = if t.column_widths.is_null() {
                None
            } else {
                Some(slice(t.column_widths, t.column_count, 16384)?.to_vec())
            };
            let mut rows = Vec::new();
            for row in self.array(t.rows, t.row_count)? {
                let mut cells = Vec::new();
                for c in self.array(row.cells, row.cell_count)? {
                    let blocks = self.blocks(c.blocks, c.block_count, true)?;
                    cells.push(EditCell {
                        id: c.id,
                        blocks,
                        unsupported: c.unsupported,
                        changed: c.changed,
                        opaque_xml: self.blob(c.opaque_xml, c.opaque_size)?.to_vec(),
                    });
                }
                rows.push(EditRow {
                    id: row.id,
                    cells,
                    source_index: row.source_index,
                    opaque_xml: self.blob(row.opaque_xml, row.opaque_size)?.to_vec(),
                });
            }
            Ok(EditTable {
                rows,
                column_count: t.column_count,
                width_twips: t.width_twips,
                borders: borders(t.borders)?,
                changed: t.changed,
                column_widths,
            })
        }
    }
    unsafe fn blocks(
        &mut self,
        p: *const exr_edit_block,
        n: usize,
        cell: bool,
    ) -> Result<Vec<EditBlock>> {
        // SAFETY: optional table/image pointers are checked before copying.
        unsafe {
            self.array(p, n)?
                .iter()
                .map(|b| {
                    let kind = match b.kind {
                        EXR_EDIT_PARAGRAPH => EditBlockKind::Paragraph,
                        EXR_EDIT_TABLE => EditBlockKind::Table,
                        EXR_EDIT_PAGE_BREAK => EditBlockKind::PageBreak,
                        EXR_EDIT_OPAQUE_BLOCK => EditBlockKind::OpaqueBlock,
                        EXR_EDIT_IMAGE => EditBlockKind::Image,
                        _ => return Err(Error::argument("Invalid block type")),
                    };
                    if (!b.table.is_null() && (cell || kind != EditBlockKind::Table))
                        || (!b.image.is_null() && (cell || kind != EditBlockKind::Image))
                    {
                        return Err(Error::argument("Invalid nested editing payload"));
                    }
                    Ok(EditBlock {
                        id: b.id,
                        section_id: b.section_id,
                        kind,
                        props: para_props(&b.props)?,
                        runs: self.runs(b.runs, b.run_count)?,
                        opaque_xml: self.blob(b.opaque_xml, b.opaque_size)?.to_vec(),
                        table: if b.table.is_null() {
                            None
                        } else {
                            Some(self.table(input(b.table)?)?)
                        },
                        image: if b.image.is_null() {
                            None
                        } else {
                            Some(self.image(input(b.image)?)?)
                        },
                    })
                })
                .collect()
        }
    }
    pub(super) unsafe fn create(
        &mut self,
        sections: (*const exr_edit_section, usize),
        blocks: (*const exr_edit_block, usize),
        parts: (*const exr_edit_part, usize),
        options: Option<EditOptions>,
    ) -> Result<EditDocument> {
        // SAFETY: only owned values are passed to the safe document constructor.
        unsafe {
            let sections = self
                .array(sections.0, sections.1)?
                .iter()
                .map(section)
                .collect::<Result<Vec<_>>>()?;
            let blocks = self.blocks(blocks.0, blocks.1, false)?;
            let parts = self
                .array(parts.0, parts.1)?
                .iter()
                .map(|p| {
                    Ok(EditPart {
                        id: p.id,
                        name: string(p.name)?.to_owned(),
                        data: Arc::from(self.blob(p.data, p.size)?),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            EditDocument::create(&sections, &blocks, &parts, options)
        }
    }
}
