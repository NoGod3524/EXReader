// SPDX-License-Identifier: MIT

//! Full CSS 2.1 table formatting engine: grid extraction, column sizing,
//! separate and collapsed borders, cell vertical/baseline alignment, `<thead>`
//! repetition, multi-page row/cell/rowspan fragmentation, and streaming
//! checkpointable pagination.

pub(super) mod borders;
pub(super) mod sizing;

use std::sync::Arc;

use exreader_core::document::{MAX_TREE_DEPTH, NodeKind, local_name};
use exreader_core::error::{Control, Error, Result, check_cancelled};

use crate::css::{
    BorderCollapse, BorderSide, ComputedStyle, CssDisplay, CssLength, FloatSide, TableLayout,
    VerticalAlign,
};
use crate::layout::{
    BoxKind, FlowBuilder, InlineAtom, InlineRun, LayoutBox, Line, border_width,
    can_use_compact_border,
};
use crate::text::{Glyph, WritingMode};

use borders::{CollapsedGrid, PlacedRow, emit_collapsed_page_borders};
use sizing::compute_column_widths;

const MAX_TABLE_COLUMNS: usize = 64;
const MAX_TABLE_ROWS: usize = 4096;
const MAX_TABLE_CELLS: usize = 4096;
const MAX_TABLE_NESTING: usize = 8;
const MAX_TABLE_PAGES: usize = 65_536;
/// Floats that may be live at once across the cells of one coupled row group, including
/// the floats already beside the table.
const MAX_TABLE_FLOAT_CURSORS: usize = 128;
/// Block extent of the virtual page a cell is laid out on, and the tallest row group.
/// `f32` still resolves 1/16 px here, so page-sized steps always advance.
const VIRTUAL_BLOCK_EXTENT: f32 = 1_000_000.0;
/// Share of each page that a repeated header, leading gap or bottom reserve must leave free.
const MIN_BODY_FRACTION: f32 = 0.125;
const FAST_ROW_CHUNK_BYTES: usize = 4096;

#[derive(Debug, Clone)]
pub(super) struct ColSpec {
    pub(super) col_node: Option<usize>,
    pub(super) group_node: Option<usize>,
    pub(super) group_start: usize,
    pub(super) group_end: usize,
    pub(super) width: CssLength,
    pub(super) height: CssLength,
}

#[derive(Debug, Clone)]
pub(super) struct RowSpec {
    pub(super) node: usize,
    pub(super) group_node: Option<usize>,
    pub(super) group_start: usize,
    pub(super) group_end: usize,
}

#[derive(Debug, Clone)]
pub(super) struct CellSpec {
    pub(super) node: usize,
    pub(super) row: usize,
    pub(super) col: usize,
    pub(super) rowspan: usize,
    pub(super) colspan: usize,
    pub(super) st: ComputedStyle,
}

#[derive(Debug, Clone)]
pub(super) struct TableGrid {
    pub(super) table_node: usize,
    pub(super) cols: Vec<ColSpec>,
    pub(super) rows: Vec<RowSpec>,
    pub(super) cells: Vec<CellSpec>,
    pub(super) slots: Vec<Vec<Option<usize>>>,
    pub(super) ncols: usize,
    pub(super) header_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowSection {
    Header,
    Body,
    Footer,
}

struct RowWalkFrame {
    next: Option<usize>,
    section: RowSection,
    group_node: Option<usize>,
}

impl TableGrid {
    pub(super) fn extract(builder: &FlowBuilder<'_>, table_node: usize) -> Result<Self> {
        Self::extract_with_control(builder, table_node, None)
    }

    pub(super) fn extract_with_control(
        builder: &FlowBuilder<'_>,
        table_node: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let max_nodes = builder.source.node_count();
        let mut nesting = 1usize;
        let mut ancestor = builder.source.parent(table_node);
        let mut ancestor_steps = 0usize;
        while let Some(node) = ancestor {
            ancestor_steps += 1;
            if ancestor_steps > max_nodes {
                return Err(Error::limit("Table ancestor chain exceeds document size"));
            }
            nesting += usize::from(
                builder.source.kind(node) == NodeKind::Table
                    || builder.source.style(node).display == CssDisplay::Table,
            );
            ancestor = builder.source.parent(node);
        }
        if nesting > MAX_TABLE_NESTING {
            return Err(Error::limit("Tables are nested more than 8 levels deep"));
        }
        let mut cols = Vec::new();
        let mut header_rows: Vec<(usize, Option<usize>)> = Vec::new();
        let mut body_rows: Vec<(usize, Option<usize>)> = Vec::new();
        let mut footer_rows: Vec<(usize, Option<usize>)> = Vec::new();

        // Walk descendants iteratively in document order to locate computed
        // `display: table-row` nodes even when wrapped inside ordinary containers,
        // while preserving row-group (`thead` / `tbody` / `tfoot`) membership and
        // skipping hidden/unprojected subtrees and nested tables.
        let mut stack = vec![RowWalkFrame {
            next: builder.source.first_child(table_node),
            section: RowSection::Body,
            group_node: None,
        }];
        let mut visited = 0usize;
        while let Some(frame) = stack.last_mut() {
            let Some(c) = frame.next else {
                stack.pop();
                continue;
            };
            frame.next = builder.source.next_sibling(c);
            visited += 1;
            if visited.trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            if visited > max_nodes {
                return Err(Error::limit("Table structure exceeds document size"));
            }
            let section = frame.section;
            let group_node = frame.group_node;
            let is_direct_child = stack.len() == 1;

            let st = builder.source.style(c);
            let kind = builder.source.kind(c);
            let name = builder.source.name(c);
            let local = name.as_deref().map_or("", local_name);
            if st.display == CssDisplay::None
                || builder.source.start(c).is_none()
                || local.eq_ignore_ascii_case("object")
            {
                continue;
            }
            match st.display {
                CssDisplay::TableColumnGroup if is_direct_child => {
                    let group_start = cols.len();
                    let mut had_col = false;
                    let mut gc = builder.source.first_child(c);
                    while let Some(col_n) = gc {
                        let cst = builder.source.style(col_n);
                        if cst.display == CssDisplay::TableColumn
                            && builder.source.start(col_n).is_some()
                        {
                            had_col = true;
                            let span = parse_span(builder.source.attr(col_n, "span").as_deref(), 1);
                            if cols.len().saturating_add(span) > MAX_TABLE_COLUMNS {
                                return Err(Error::limit("Table exceeds 64 columns"));
                            }
                            let w = if cst.width == CssLength::Auto {
                                st.width
                            } else {
                                cst.width
                            };
                            let h = if cst.height == CssLength::Auto {
                                st.height
                            } else {
                                cst.height
                            };
                            for _ in 0..span {
                                cols.push(ColSpec {
                                    col_node: Some(col_n),
                                    group_node: Some(c),
                                    group_start,
                                    group_end: 0,
                                    width: w,
                                    height: h,
                                });
                            }
                        }
                        gc = builder.source.next_sibling(col_n);
                    }
                    if !had_col {
                        let span = parse_span(builder.source.attr(c, "span").as_deref(), 1);
                        if cols.len().saturating_add(span) > MAX_TABLE_COLUMNS {
                            return Err(Error::limit("Table exceeds 64 columns"));
                        }
                        for _ in 0..span {
                            cols.push(ColSpec {
                                col_node: None,
                                group_node: Some(c),
                                group_start,
                                group_end: 0,
                                width: st.width,
                                height: st.height,
                            });
                        }
                    }
                    let group_end = cols.len();
                    for spec in &mut cols[group_start..group_end] {
                        spec.group_end = group_end;
                    }
                }
                CssDisplay::TableColumn if is_direct_child => {
                    let span = parse_span(builder.source.attr(c, "span").as_deref(), 1);
                    if cols.len().saturating_add(span) > MAX_TABLE_COLUMNS {
                        return Err(Error::limit("Table exceeds 64 columns"));
                    }
                    for _ in 0..span {
                        cols.push(ColSpec {
                            col_node: Some(c),
                            group_node: None,
                            group_start: 0,
                            group_end: 0,
                            width: st.width,
                            height: st.height,
                        });
                    }
                }
                CssDisplay::TableColumnGroup | CssDisplay::TableColumn | CssDisplay::Table => {}
                CssDisplay::TableRow => {
                    if header_rows.len() + body_rows.len() + footer_rows.len() >= MAX_TABLE_ROWS {
                        return Err(Error::limit("Table exceeds 4096 rows"));
                    }
                    match section {
                        RowSection::Header => header_rows.push((c, group_node)),
                        RowSection::Body => body_rows.push((c, group_node)),
                        RowSection::Footer => footer_rows.push((c, group_node)),
                    }
                    // Stop descending once a row is collected so nested tables inside
                    // cells are never visited as part of the outer table.
                }
                CssDisplay::TableHeaderGroup => {
                    if let Some(first) = builder.source.first_child(c) {
                        if stack.len() >= MAX_TREE_DEPTH {
                            return Err(Error::limit("Table nesting depth exceeded"));
                        }
                        stack.push(RowWalkFrame {
                            next: Some(first),
                            section: RowSection::Header,
                            group_node: Some(c),
                        });
                    }
                }
                CssDisplay::TableRowGroup => {
                    if let Some(first) = builder.source.first_child(c) {
                        if stack.len() >= MAX_TREE_DEPTH {
                            return Err(Error::limit("Table nesting depth exceeded"));
                        }
                        let next_section = if local.eq_ignore_ascii_case("tfoot") {
                            RowSection::Footer
                        } else {
                            RowSection::Body
                        };
                        stack.push(RowWalkFrame {
                            next: Some(first),
                            section: next_section,
                            group_node: Some(c),
                        });
                    }
                }
                _ => {
                    if kind != NodeKind::Table
                        && let Some(first) = builder.source.first_child(c)
                    {
                        if stack.len() >= MAX_TREE_DEPTH {
                            return Err(Error::limit("Table nesting depth exceeded"));
                        }
                        stack.push(RowWalkFrame {
                            next: Some(first),
                            section,
                            group_node,
                        });
                    }
                }
            }
        }

        let header_count = header_rows.len();
        let mut raw_rows: Vec<(usize, Option<usize>, bool)> =
            Vec::with_capacity(header_rows.len() + body_rows.len() + footer_rows.len());
        for (r, g) in header_rows {
            raw_rows.push((r, g, true));
        }
        for (r, g) in body_rows {
            raw_rows.push((r, g, false));
        }
        for (r, g) in footer_rows {
            raw_rows.push((r, g, false));
        }

        let nrows = raw_rows.len();
        if nrows > MAX_TABLE_ROWS {
            return Err(Error::limit("Table exceeds 4096 rows"));
        }
        let mut rows = Vec::with_capacity(nrows);
        let mut i = 0;
        while i < nrows {
            let g = raw_rows[i].1;
            let start = i;
            if let Some(gn) = g {
                while i < nrows && raw_rows[i].1 == Some(gn) {
                    i += 1;
                }
                for &(rn, _, _) in &raw_rows[start..i] {
                    rows.push(RowSpec {
                        node: rn,
                        group_node: Some(gn),
                        group_start: start,
                        group_end: i,
                    });
                }
            } else {
                rows.push(RowSpec {
                    node: raw_rows[i].0,
                    group_node: None,
                    group_start: i,
                    group_end: i + 1,
                });
                i += 1;
            }
        }

        // Populate 2D occupancy grid.
        let mut slots: Vec<Vec<Option<usize>>> = vec![Vec::new(); nrows];
        let mut cells = Vec::new();
        let mut max_cols = cols.len();

        for ri in 0..nrows {
            if ri.trailing_zeros() >= 6 {
                check_cancelled(control)?;
            }
            let row_node = rows[ri].node;
            let section_end = if rows[ri].group_node.is_some() {
                rows[ri].group_end
            } else {
                nrows
            };
            let mut ci = 0usize;
            let mut cell_child = builder.source.first_child(row_node);
            while let Some(cn) = cell_child {
                let cst = builder.source.style(cn);
                let cname = builder.source.name(cn);
                let clocal = cname.as_deref().map_or("", local_name);
                if cst.display == CssDisplay::TableCell
                    && builder.source.start(cn).is_some()
                    && !clocal.eq_ignore_ascii_case("object")
                {
                    while slots[ri].get(ci).is_some_and(Option::is_some) {
                        ci += 1;
                    }
                    let colspan = parse_span(builder.source.attr(cn, "colspan").as_deref(), 1);
                    if ci.saturating_add(colspan) > MAX_TABLE_COLUMNS {
                        return Err(Error::limit("Table exceeds 64 columns"));
                    }
                    let raw_rowspan = builder
                        .source
                        .attr(cn, "rowspan")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(1);
                    let max_rs = section_end.saturating_sub(ri).max(1);
                    let rowspan = if raw_rowspan == 0 {
                        max_rs
                    } else {
                        raw_rowspan.min(max_rs)
                    };
                    let cell_idx = cells.len();
                    if cell_idx >= MAX_TABLE_CELLS {
                        return Err(Error::limit("Table exceeds 4096 cells"));
                    }
                    cells.push(CellSpec {
                        node: cn,
                        row: ri,
                        col: ci,
                        rowspan,
                        colspan,
                        st: cst.clone(),
                    });
                    for row_slots in &mut slots[ri..ri + rowspan] {
                        if row_slots.len() < ci + colspan {
                            row_slots.resize(ci + colspan, None);
                        }
                        row_slots[ci..ci + colspan].fill(Some(cell_idx));
                    }
                    ci += colspan;
                    max_cols = max_cols.max(ci);
                }
                cell_child = builder.source.next_sibling(cn);
            }
        }
        if max_cols > MAX_TABLE_COLUMNS {
            return Err(Error::limit("Table exceeds 64 columns"));
        }
        for row_slots in &mut slots {
            row_slots.resize(max_cols, None);
        }

        Ok(Self {
            table_node,
            cols,
            rows,
            cells,
            slots,
            ncols: max_cols,
            header_count,
        })
    }

    /// Indices of the cells that start in `rows`; cells are stored in row order.
    fn cells_starting_in(&self, rows: std::ops::Range<usize>) -> std::ops::Range<usize> {
        self.cells.partition_point(|cell| cell.row < rows.start)
            ..self.cells.partition_point(|cell| cell.row < rows.end)
    }
}

fn parse_span(attr: Option<&str>, default: usize) -> usize {
    attr.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

/// Laid-out content of a single cell in cell-local coordinates (origin at the cell's
/// content-box start, block progression starting at 0.0).
#[derive(Clone)]
struct CellContent {
    lines: Vec<Line>,
    glyphs: Vec<Glyph>,
    boxes: Vec<LayoutBox>,
    content_block_size: f32,
    first_baseline: Option<f32>,
    fallback_baseline: Option<f32>,
    float_peak: usize,
}

/// A laid-out cell positioned within its row-band.
#[derive(Clone)]
struct BandCell {
    cell_idx: usize,
    inline_start: f32, // relative to page margin (page_space - margin)
    inline_size: f32,
    band_b0: f32, // band-local block start
    band_b1: f32, // band-local block end
    inset_b0: f32,
    inset_b1: f32,
    deferred: f32,
    inset_i0: f32,
    content_shift: f32, // vertical-align shift from inset_b0
    content: CellContent,
}

impl BandCell {
    /// Band-local block position of the cell's content origin.
    fn content_origin(&self) -> f32 {
        self.band_b0 + self.inset_b0 + self.content_shift
    }
}

/// A laid-out band of rows `[row_start..row_end)` coupled by `rowspan`, ready to be
/// emitted whole or sliced across pages.
#[derive(Clone)]
struct RowBand {
    row_start: usize,
    row_end: usize,
    row_offsets: Vec<(f32, f32)>, // per row in band: (band_b0, band_b1)
    total_h: f32,
    cells: Vec<BandCell>,
    first_row_baseline: Option<f32>,
    float_peak: usize,
}

impl RowBand {
    fn memory_size(&self) -> usize {
        self.row_offsets.capacity() * size_of::<(f32, f32)>()
            + self.cells.capacity() * size_of::<BandCell>()
            + self
                .cells
                .iter()
                .map(|cell| {
                    cell.content.lines.capacity() * size_of::<Line>()
                        + cell.content.glyphs.capacity() * size_of::<Glyph>()
                        + cell.content.boxes.capacity() * size_of::<LayoutBox>()
                })
                .sum::<usize>()
    }
}

/// Streaming cursor for a huge single-text fixed-layout table row (`large_fixed`).
#[derive(Clone)]
struct FastLargeRow {
    row_idx: usize,
    cells: Vec<FastCellCursor>,
    started: bool,
}

impl FastLargeRow {
    /// Block space needed before the first line of every cell can be placed.
    fn first_line_extent(&self, builder: &FlowBuilder<'_>) -> f32 {
        self.cells
            .iter()
            .map(|cell| {
                let st = builder.source.style(cell.text_node);
                cell.inset_b0 + st.font_size * st.line_height
            })
            .fold(0.0, f32::max)
    }
}

#[derive(Clone)]
struct FastCellCursor {
    cell_idx: usize,
    text_node: usize,
    at: usize,
    end: usize,
    inline_start: f32,
    inline_size: f32,
    inset_b0: f32,
    inset_b1: f32,
    inset_i0: f32,
    inset_i1: f32,
}

/// Checkpointable incremental state of a table being paginated across pages.
#[derive(Clone)]
pub(crate) struct TableContinuation {
    grid: Arc<TableGrid>,
    table_st: ComputedStyle,
    vertical: bool,
    rl: bool,
    collapse: bool,
    collapsed: Option<Arc<CollapsedGrid>>,
    col_spacing: f32,
    row_spacing: f32,
    table_inline_start: f32, // relative to page margin
    table_outer_inline: f32,
    col_starts: Vec<f32>, // relative to page margin
    col_widths: Vec<f32>,
    col_lines: Vec<f32>, // page-space coordinates (for collapsed borders)
    explicit_table_block: Option<f32>,
    header_band: Option<Arc<RowBand>>,
    next_row: usize,
    active_band: Option<RowBand>,
    band_cursor: f32,
    grid_position: f32,
    fast_row: Option<FastLargeRow>,
    started: bool,
    needs_page_start: bool,
    finished_pages: usize,
    table_start_off: usize,
    table_end_off: usize,
}

impl TableContinuation {
    pub(crate) fn memory_size(&self) -> usize {
        size_of::<Self>()
            + self.col_starts.capacity() * size_of::<f32>()
            + self.col_widths.capacity() * size_of::<f32>()
            + self.col_lines.capacity() * size_of::<f32>()
            + self.active_band.as_ref().map_or(0, RowBand::memory_size)
            + self.header_band.as_ref().map_or(0, |b| b.memory_size())
            + self
                .fast_row
                .as_ref()
                .map_or(0, |row| row.cells.capacity() * size_of::<FastCellCursor>())
    }

    fn is_header(&self, band: &RowBand) -> bool {
        band.row_start < self.grid.header_count
    }

    /// Table padding, border and gap before the first row.
    fn opening_lead(&self) -> f32 {
        if let Some(collapsed) = &self.collapsed {
            return collapsed.outer_row_start_half;
        }
        let (side, _, _, _) = CollapsedGrid::physical_sides(self.vertical, self.rl);
        self.row_spacing
            + self.table_st.padding[side].max(0.0)
            + border_width(self.table_st.borders[side])
    }

    /// Table padding and border after the gap that follows the last row.
    fn closing_trail(&self) -> f32 {
        if let Some(collapsed) = &self.collapsed {
            return collapsed.outer_row_end_half;
        }
        let (_, side, _, _) = CollapsedGrid::physical_sides(self.vertical, self.rl);
        self.table_st.padding[side].max(0.0) + border_width(self.table_st.borders[side])
    }

    /// Space kept below `band` for the edge that closes it on this page.
    fn bottom_reserve(&self, band: &RowBand) -> f32 {
        if self.next_row >= self.grid.rows.len() {
            let gap = if self.collapse { 0.0 } else { self.row_spacing };
            return gap + self.closing_trail();
        }
        self.collapsed.as_ref().map_or(0.0, |collapsed| {
            collapsed.row_edges[band.row_end]
                .iter()
                .map(|b| border_width(*b))
                .fold(0.0, f32::max)
                * 0.5
        })
    }

    /// Gap above the first row of a continuation page without a repeated header.
    fn continuation_lead(&self, cap: f32) -> f32 {
        self.collapsed
            .as_ref()
            .map_or(self.row_spacing, |collapsed| collapsed.outer_row_start_half)
            .min(cap * MIN_BODY_FRACTION)
    }

    /// Gap above a repeated header. A collapsed header starts at the page edge, where its
    /// top line is clipped to the content area instead of reserving the outer half again.
    fn header_lead(&self, cap: f32) -> f32 {
        if self.collapse {
            0.0
        } else {
            self.continuation_lead(cap)
        }
    }

    /// The `<thead>` band, unless repeating it would leave too little room for body rows.
    fn repeated_header(&self, cap: f32) -> Option<&Arc<RowBand>> {
        self.header_band.as_ref().filter(|header| {
            self.header_lead(cap) + header.total_h + self.row_spacing
                <= cap * (1.0 - MIN_BODY_FRACTION)
        })
    }

    /// Block position at which `band` would start on a new page.
    fn continuation_offset(&self, band: &RowBand, cap: f32) -> f32 {
        self.repeated_header(cap)
            .filter(|_| !self.is_header(band))
            .map_or_else(
                || self.continuation_lead(cap),
                |header| self.header_lead(cap) + header.total_h + self.row_spacing,
            )
    }
}

/// Entry point called from `FlowBuilder` for both whole-document layout and streaming pagination.
pub(super) fn enter_table(
    builder: &mut FlowBuilder<'_>,
    table_node: usize,
    avail_x: f32,
    avail_w: f32,
    table_st: &ComputedStyle,
    control: Option<&Control<'_>>,
) -> Result<Option<f32>> {
    check_cancelled(control)?;
    let state = prepare_table(builder, table_node, avail_x, avail_w, table_st, control)?;
    let Some(state) = state else {
        return Ok(None);
    };
    let first_baseline = state
        .header_band
        .as_ref()
        .and_then(|b| b.first_row_baseline);
    if builder.streaming {
        builder.table_resume = Some(state);
        step_table_streaming(builder, control)?;
        Ok(first_baseline)
    } else {
        let mut st = state;
        let mut first_row_bl = first_baseline;
        step_table_loop(builder, &mut st, &mut first_row_bl, control)?;
        Ok(first_row_bl)
    }
}

/// Resume an in-progress table in streaming pagination mode.
pub(super) fn step_table_streaming(
    builder: &mut FlowBuilder<'_>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let Some(mut state) = builder.table_resume.take() else {
        return Ok(());
    };
    let mut dummy_bl = None;
    let done = step_table_loop(builder, &mut state, &mut dummy_bl, control)?;
    if !done {
        builder.table_resume = Some(state);
    }
    Ok(())
}

/// Measure only the row bands which can intersect a float on this page.
pub(super) fn occupied_height(
    parent: &FlowBuilder<'_>,
    node: usize,
    width: f32,
    style: &ComputedStyle,
    control: Option<&Control<'_>>,
) -> Result<(f32, f32)> {
    let mut probe = parent.sub_builder(parent.config.clone(), parent.writing_mode);
    let Some(cont) = prepare_table(&mut probe, node, 0.0, width, style, control)? else {
        return Ok((0.0, 0.0));
    };
    let cap = parent.block_capacity();
    let mut height = probe.cursor_block + cont.opening_lead() + cont.closing_trail();
    let mut row = 0;
    let mut first = 0.0;
    while row < cont.grid.rows.len() && height < cap {
        let end = find_band_end(&cont.grid, row);
        let band = build_row_band(&probe, &cont, row, end, control)?;
        height += band.total_h + cont.row_spacing;
        if row == 0 {
            first = height;
        }
        row = end;
    }
    Ok((height.min(cap), first))
}

fn prepare_table(
    builder: &mut FlowBuilder<'_>,
    table_node: usize,
    avail_x: f32,
    avail_w: f32,
    table_st: &ComputedStyle,
    control: Option<&Control<'_>>,
) -> Result<Option<TableContinuation>> {
    let grid = TableGrid::extract_with_control(builder, table_node, control)?;
    if grid.ncols == 0 || grid.rows.is_empty() {
        return Ok(None);
    }
    let vertical = builder.writing_mode.is_vertical();
    let rl = builder.writing_mode == WritingMode::VerticalRl;
    let collapse = table_st.border_collapse == BorderCollapse::Collapse;
    let collapsed = collapse.then(|| {
        Arc::new(CollapsedGrid::resolve(
            &grid, builder, table_st, vertical, rl,
        ))
    });

    let avail_inline = if vertical {
        avail_w.min(builder.content_h)
    } else {
        avail_w
    };
    let (m_i0, m_i1, auto_i0, auto_i1, m_b0) = if vertical {
        (
            table_st.margin[0].max(0.0),
            table_st.margin[2].max(0.0),
            table_st.margin_auto[0],
            table_st.margin_auto[2],
            if rl {
                table_st.margin[1].max(0.0)
            } else {
                table_st.margin[3].max(0.0)
            },
        )
    } else {
        (
            table_st.margin[3].max(0.0),
            table_st.margin[1].max(0.0),
            table_st.margin_auto[3],
            table_st.margin_auto[1],
            table_st.margin[0].max(0.0),
        )
    };
    let max_table_inline = (avail_inline - m_i0 - m_i1).max(1.0);
    let (table_outer_inline, col_widths) = compute_column_widths(
        builder,
        &grid,
        table_st,
        max_table_inline,
        collapsed.as_deref(),
        vertical,
        control,
    )?;

    let col_spacing = if collapse {
        0.0
    } else if vertical {
        table_st.border_spacing_v.max(0.0)
    } else {
        table_st.border_spacing.max(0.0)
    };
    let row_spacing = if collapse {
        0.0
    } else if vertical {
        table_st.border_spacing.max(0.0)
    } else {
        table_st.border_spacing_v.max(0.0)
    };

    let base_inline = avail_x;
    let table_inline_start = if auto_i0 && auto_i1 && avail_inline > table_outer_inline {
        base_inline + (avail_inline - table_outer_inline) * 0.5
    } else {
        base_inline + m_i0
    };

    let (start_inset_inline, _) = if let Some(ref cg) = collapsed {
        (cg.outer_col_start_half, cg.outer_col_end_half)
    } else if vertical {
        (
            table_st.padding[0].max(0.0) + border_width(table_st.borders[0]) + col_spacing,
            table_st.padding[2].max(0.0) + border_width(table_st.borders[2]) + col_spacing,
        )
    } else {
        (
            table_st.padding[3].max(0.0) + border_width(table_st.borders[3]) + col_spacing,
            table_st.padding[1].max(0.0) + border_width(table_st.borders[1]) + col_spacing,
        )
    };

    let mut col_starts = Vec::with_capacity(grid.ncols);
    let mut cur = table_inline_start + start_inset_inline;
    for &w in &col_widths {
        col_starts.push(cur);
        cur += w + col_spacing;
    }
    let mut col_lines = Vec::with_capacity(grid.ncols + 1);
    let mut line_pos = builder.margin + table_inline_start + start_inset_inline;
    col_lines.push(line_pos);
    for &w in &col_widths {
        line_pos += w;
        col_lines.push(line_pos);
    }

    let explicit_table_block = {
        let len = if vertical {
            table_st.width
        } else {
            table_st.height
        };
        match len {
            CssLength::Px(v) if v > 0.0 => Some(v),
            CssLength::Percent(p) if p > 0.0 => Some(builder.block_capacity() * p / 100.0),
            _ => None,
        }
    };

    if m_b0 > 0.0 {
        builder.cursor_block += m_b0;
    }

    let table_start_off = builder
        .source
        .start(table_node)
        .unwrap_or(builder.last_offset);
    let table_end_off = builder.source.end(table_node).unwrap_or(table_start_off);

    let mut cont = TableContinuation {
        grid: Arc::new(grid),
        table_st: table_st.clone(),
        vertical,
        rl,
        collapse,
        collapsed,
        col_spacing,
        row_spacing,
        table_inline_start,
        table_outer_inline,
        col_starts,
        col_widths,
        col_lines,
        explicit_table_block,
        header_band: None,
        next_row: 0,
        active_band: None,
        band_cursor: 0.0,
        grid_position: 0.,
        fast_row: None,
        started: false,
        needs_page_start: false,
        finished_pages: 0,
        table_start_off,
        table_end_off,
    };

    // Pre-build `<thead>` band once so it can repeat cleanly at the top of continuation pages.
    if cont.grid.header_count > 0 {
        let band = build_row_band(builder, &cont, 0, cont.grid.header_count, control)?;
        builder.float_peak = builder.float_peak.max(band.float_peak);
        cont.header_band = Some(Arc::new(band));
    }

    Ok(Some(cont))
}

fn find_band_end(grid: &TableGrid, start_row: usize) -> usize {
    let mut end = start_row + 1;
    let mut r = start_row;
    while r < end && r < grid.rows.len() {
        for cell in &grid.cells[grid.cells_starting_in(r..r + 1)] {
            end = end.max(cell.row + cell.rowspan);
        }
        r += 1;
    }
    end.min(grid.rows.len())
}

/// Detect a huge single-text-run row in a fixed-layout table (e.g. `table-fragments-large-fixed.epub`)
/// that should be streamed incrementally per page instead of shaping 1 MiB up front.
fn try_make_fast_large_row(
    builder: &FlowBuilder<'_>,
    cont: &TableContinuation,
    row_idx: usize,
) -> Option<FastLargeRow> {
    if cont.table_st.table_layout != TableLayout::Fixed
        || cont.vertical
        || cont.collapse
        || cont.grid.header_count > 0
        || !builder.allow_breaks
    {
        return None;
    }
    if find_band_end(&cont.grid, row_idx) != row_idx + 1 {
        return None;
    }
    let row_st = builder.source.style(cont.grid.rows[row_idx].node);
    if row_st.height != CssLength::Auto {
        return None;
    }
    let mut cursors = Vec::new();
    let mut any_huge = false;
    for ci in cont.grid.cells_starting_in(row_idx..row_idx + 1) {
        let cell = &cont.grid.cells[ci];
        if !matches!(
            cell.st.vertical_align,
            VerticalAlign::Top | VerticalAlign::Baseline
        ) || cell.st.height != CssLength::Auto
        {
            return None;
        }
        let leaf = single_text_leaf(builder, cell.node)?;
        let (text_node, start, end) = leaf;
        if end.saturating_sub(start) > 4096 {
            any_huge = true;
        }
        let span_w: f32 = (cell.col..(cell.col + cell.colspan))
            .map(|k| cont.col_widths[k])
            .sum::<f32>()
            + cont.col_spacing * (cell.colspan.saturating_sub(1)) as f32;
        let (inset_b0, inset_b1, inset_i0, inset_i1) = cell_box_insets(cell, cont, span_w);
        cursors.push(FastCellCursor {
            cell_idx: ci,
            text_node,
            at: start,
            end,
            inline_start: cont.col_starts[cell.col],
            inline_size: span_w,
            inset_b0,
            inset_b1,
            inset_i0,
            inset_i1,
        });
    }
    any_huge.then_some(FastLargeRow {
        row_idx,
        cells: cursors,
        started: false,
    })
}

fn single_text_leaf(builder: &FlowBuilder<'_>, mut node: usize) -> Option<(usize, usize, usize)> {
    loop {
        let st = builder.source.style(node);
        if st.display == CssDisplay::None || st.float_side != FloatSide::None {
            return None;
        }
        if builder.source.kind(node) == NodeKind::Text {
            let s = builder.source.start(node)?;
            let e = builder.source.end(node)?;
            return Some((node, s, e));
        }
        let first = builder.source.first_child(node)?;
        if builder.source.next_sibling(first).is_some() {
            return None;
        }
        node = first;
    }
}

fn cell_box_insets(
    cell: &CellSpec,
    cont: &TableContinuation,
    span_inline: f32,
) -> (f32, f32, f32, f32) {
    let pad = |side: usize| -> f32 {
        if let Some(pct) = cell.st.padding_pct[side] {
            span_inline * pct / 100.0
        } else {
            cell.st.padding[side].max(0.0)
        }
    };
    let (b0, b1, i0, i1) = CollapsedGrid::physical_sides(cont.vertical, cont.rl);
    let (p_b0, p_b1, p_i0, p_i1) = (pad(b0), pad(b1), pad(i0), pad(i1));
    if let Some(ref cg) = cont.collapsed {
        let (r0, r1, c0, c1) = cg.cell_insets(cell.row, cell.rowspan, cell.col, cell.colspan);
        (p_b0 + r0, p_b1 + r1, p_i0 + c0, p_i1 + c1)
    } else {
        let edge = |side: usize| border_width(cell.st.borders[side]);
        (
            p_b0 + edge(b0),
            p_b1 + edge(b1),
            p_i0 + edge(i0),
            p_i1 + edge(i1),
        )
    }
}

/// Rows of one table that share the page being assembled.
struct TablePage {
    /// Block position where the table box starts on this page.
    block_start: f32,
    /// Index of the table box, which paints below its cells.
    insert_at: usize,
    has_rows: bool,
    /// True once the page holds something besides a repeated header.
    has_body: bool,
    collapsed_rows: Vec<PlacedRow>,
}

impl TablePage {
    fn begin(builder: &FlowBuilder<'_>) -> Self {
        Self {
            block_start: builder.cursor_block,
            insert_at: builder.boxes.len(),
            has_rows: false,
            has_body: builder.has_page_content(),
            collapsed_rows: Vec::new(),
        }
    }
}

/// Returns `true` when the entire table has finished; `false` when paused at a streaming page boundary.
///
/// Every page consumes a positive part of the current band: either it ends at a line or
/// box boundary past the start, or it takes a whole atomic item, or it advances by at
/// least one eighth of the page. Together with the band extent and page limits this
/// bounds both the number of pages and the repeated header output.
fn step_table_loop(
    builder: &mut FlowBuilder<'_>,
    cont: &mut TableContinuation,
    first_row_baseline: &mut Option<f32>,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    let cap = (builder.block_capacity() - builder.open_bottom_inset()).max(1.);
    let min_step = (cap * MIN_BODY_FRACTION).max(1.0);

    let mut page = if cont.started {
        TablePage::begin(builder)
    } else {
        cont.started = true;
        open_table(builder, cont, cap, control)?
    };

    loop {
        check_cancelled(control)?;
        if std::mem::take(&mut cont.needs_page_start) {
            start_continuation_page(builder, cont, &mut page, cap);
        }

        if let Some(mut fast) = cont.fast_row.take() {
            let finished = step_fast_large_row(builder, cont, &mut fast, control)?;
            page.has_rows = true;
            page.has_body = true;
            if finished {
                cont.next_row = fast.row_idx + 1;
                builder.cursor_block += cont.row_spacing;
            } else {
                cont.fast_row = Some(fast);
                if break_table_page(builder, cont, &mut page, control)? {
                    return Ok(false);
                }
            }
            continue;
        }

        let mut band = if let Some(band) = cont.active_band.take() {
            band
        } else if cont.next_row >= cont.grid.rows.len() {
            break;
        } else if let Some(header) = cont.header_band.as_ref().filter(|_| cont.next_row == 0) {
            cont.next_row = header.row_end;
            RowBand::clone(header)
        } else if let Some(fast) = try_make_fast_large_row(builder, cont, cont.next_row) {
            let first_line = fast.first_line_extent(builder);
            cont.fast_row = Some(fast);
            if page.has_body
                && builder.cursor_block + first_line > cap
                && break_table_page(builder, cont, &mut page, control)?
            {
                return Ok(false);
            }
            continue;
        } else {
            let band_end = find_band_end(&cont.grid, cont.next_row);
            let band = build_row_band(builder, cont, cont.next_row, band_end, control)?;
            builder.float_peak = builder.float_peak.max(band.float_peak);
            if cont.next_row == 0 && first_row_baseline.is_none() {
                *first_row_baseline = band.first_row_baseline;
            }
            cont.next_row = band_end;
            band
        };

        let start = cont.band_cursor;
        let remaining = (band.total_h - start).max(0.0);
        let reserve = cont.bottom_reserve(&band).min(min_step);
        let avail = (cap - builder.cursor_block - reserve).max(0.0);

        // An intact row group must also fit the header reservation used by
        // continuation pages. Once a row has started, the fragment budget
        // already accounts for the header painted at the top of its page.
        let header_reserve = if page.has_body && start == 0. && !cont.is_header(&band) {
            cont.repeated_header(cap).map_or(0., |head| head.total_h)
        } else {
            0.
        };
        if !builder.allow_breaks || remaining + header_reserve <= avail + 0.01 {
            let page_b0 = builder.cursor_block;
            emit_band_slice(
                builder,
                cont,
                &band,
                (start, band.total_h),
                page_b0,
                &mut page.collapsed_rows,
            );
            // Measure intact bands as differences in the table's common
            // grid, preserving fractional coordinates across page breaks.
            let next = cont.grid_position + band.total_h + cont.row_spacing;
            let delta = next - cont.grid_position - start;
            builder.cursor_block = (builder.margin + builder.cursor_block + delta) - builder.margin;
            cont.grid_position = next;
            page.has_rows = true;
            page.has_body |= !cont.is_header(&band);
            cont.band_cursor = 0.0;
            continue;
        }

        // Prefer moving an unstarted row to the next page over splitting it.
        let fresh = cap - cont.continuation_offset(&band, cap) - reserve;
        let fits_fresh_page = start == 0.0 && remaining <= fresh + 0.01;
        let separate = !fits_fresh_page
            && avail > 0.01
            && remaining > avail + 0.01
            && split_row_cells(&mut band, start, start + avail, fresh, cont.vertical)?;
        let cut = if separate {
            start + avail
        } else {
            find_safe_band_cut(
                &band.cells,
                start,
                (start + avail).min(band.total_h),
                fresh,
                cont.vertical,
                page.has_body,
                0.,
            )
            .min(band.total_h)
        };
        if page.has_body && (fits_fresh_page || cut <= start + 0.01) {
            cont.active_band = Some(band);
            if break_table_page(builder, cont, &mut page, control)? {
                return Ok(false);
            }
            continue;
        }

        let end = if cut > start + 0.01 {
            cut
        } else {
            (start + avail.max(min_step)).min(band.total_h)
        };
        let page_b0 = builder.cursor_block;
        emit_band_slice(
            builder,
            cont,
            &band,
            (start, end),
            page_b0,
            &mut page.collapsed_rows,
        );
        if separate {
            for cell in &mut band.cells {
                cell.content_shift += std::mem::take(&mut cell.deferred);
            }
        }
        builder.cursor_block = (page_b0 + end - start).min(cap);
        page.has_rows = true;
        page.has_body = true;
        if end + 0.01 >= band.total_h {
            cont.band_cursor = 0.0;
            builder.cursor_block += cont.row_spacing;
        } else {
            cont.band_cursor = end;
            cont.active_band = Some(band);
            if break_table_page(builder, cont, &mut page, control)? {
                return Ok(false);
            }
        }
    }

    builder.cursor_block += cont.closing_trail();
    finish_table_page(builder, cont, &mut page, true);
    let (_, side_end, _, _) = CollapsedGrid::physical_sides(cont.vertical, cont.rl);
    builder.cursor_block += cont.table_st.margin[side_end].max(0.0);
    Ok(true)
}

/// Place the table's leading edge, moving to a new page when only blank space would fit.
fn open_table(
    builder: &mut FlowBuilder<'_>,
    cont: &TableContinuation,
    cap: f32,
    control: Option<&Control<'_>>,
) -> Result<TablePage> {
    let lead = cont.opening_lead();
    if builder.allow_breaks && builder.cursor_block + lead >= cap {
        if builder.has_page_content() {
            builder.advance_floats(control)?;
        }
        builder.cursor_block = builder.cursor_block.min(cap * 0.5);
        let page = TablePage::begin(builder);
        builder.cursor_block = (builder.cursor_block + lead).min(cap * 0.5);
        return Ok(page);
    }
    let page = TablePage::begin(builder);
    builder.cursor_block += lead;
    Ok(page)
}

/// Emit the repeated `<thead>` (or the plain leading gap) at the top of a continuation page.
fn start_continuation_page(
    builder: &mut FlowBuilder<'_>,
    cont: &TableContinuation,
    page: &mut TablePage,
    cap: f32,
) {
    let on_header = cont
        .active_band
        .as_ref()
        .is_some_and(|band| cont.is_header(band));
    let Some(header) = cont.repeated_header(cap).filter(|_| !on_header) else {
        builder.cursor_block += cont.continuation_lead(cap);
        return;
    };
    let header = Arc::clone(header);
    // The first body row owns the page, not its repeated header.
    let row = cont
        .active_band
        .as_ref()
        .map_or(cont.next_row, |b| b.row_start);
    if let Some(row) = cont.grid.rows.get(row) {
        builder.open_page_at(row.node);
    }
    builder.cursor_block += cont.header_lead(cap);
    let page_b0 = builder.cursor_block;
    emit_band_slice(
        builder,
        cont,
        &header,
        (0.0, header.total_h),
        page_b0,
        &mut page.collapsed_rows,
    );
    builder.cursor_block += header.total_h + cont.row_spacing;
    page.has_rows = true;
}

/// Finish the current page and open the next one. Returns `true` when a streaming caller
/// must hand out the finished page before the table continues.
fn break_table_page(
    builder: &mut FlowBuilder<'_>,
    cont: &mut TableContinuation,
    page: &mut TablePage,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    finish_table_page(builder, cont, page, false);
    cont.finished_pages += 1;
    if cont.finished_pages >= MAX_TABLE_PAGES {
        return Err(Error::limit("Table exceeds 65536 pages"));
    }
    builder.advance_floats(control)?;
    cont.needs_page_start = true;
    *page = TablePage::begin(builder);
    Ok(builder.streaming && !builder.ready_pages.is_empty())
}

/// Emit the table box behind this page's cells and the collapsed border layer above them.
fn finish_table_page(
    builder: &mut FlowBuilder<'_>,
    cont: &TableContinuation,
    page: &mut TablePage,
    is_last: bool,
) {
    if !std::mem::take(&mut page.has_rows) && (is_last || page.block_start <= 0.) {
        return;
    }
    let mut borders = if cont.collapse {
        [BorderSide::default(); 4]
    } else {
        cont.table_st.borders
    };
    let (side_start, side_end, _, _) = CollapsedGrid::physical_sides(cont.vertical, cont.rl);
    if cont.vertical && cont.finished_pages > 0 {
        borders[side_start] = BorderSide::default();
    }
    if cont.vertical && !is_last {
        borders[side_end] = BorderSide::default();
    }
    if cont.table_st.background != 0 || borders.iter().any(|b| border_width(*b) > 0.0) {
        let block_end = if !is_last && !cont.vertical {
            builder.block_capacity() - builder.open_bottom_inset()
        } else {
            builder.cursor_block.min(builder.block_capacity())
        };
        let rect = make_phys_rect(
            builder,
            cont,
            (cont.table_inline_start, cont.table_outer_inline),
            (page.block_start, block_end),
        );
        if rect.width > 0.0 && rect.height > 0.0 {
            let compact = can_use_compact_border(borders);
            let (border_width, border_color) = compact.unwrap_or((0.0, 0));
            let meta = builder.pages[builder.current_page_index()];
            let page_end = meta.end.max(meta.start);
            let source_start = cont.table_start_off.clamp(meta.start, page_end);
            builder.insert_box(
                page.insert_at.min(builder.boxes.len()),
                LayoutBox {
                    kind: BoxKind::Block,
                    node: cont.grid.table_node,
                    page: builder.page,
                    resource: usize::MAX,
                    start: source_start,
                    end: cont.table_end_off.clamp(source_start, page_end),
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                    border_width,
                    background: cont.table_st.background,
                    border_color,
                    flags: 0,
                },
            );
            if compact.is_none() {
                builder.emit_rect_borders(
                    cont.grid.table_node,
                    builder.page,
                    cont.table_start_off,
                    cont.table_end_off,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    borders,
                );
            }
        }
    }
    if let Some(collapsed) = &cont.collapsed {
        emit_collapsed_page_borders(
            builder,
            collapsed,
            cont.grid.table_node,
            &cont.col_lines,
            &page.collapsed_rows,
            cont.vertical,
            cont.rl,
            cont.table_start_off,
            cont.table_end_off,
        );
    }
    page.collapsed_rows.clear();
}

/// In a tall row, each cell flows into the available block extent on its
/// own. Staggered baselines can otherwise push a shared break all the way
/// back to the first line. Keep rows tied by a rowspan on the common grid.
fn split_row_cells(
    band: &mut RowBand,
    start: f32,
    end: f32,
    fresh: f32,
    vertical: bool,
) -> Result<bool> {
    if band.row_offsets.len() != 1 || band.cells.len() < 2 {
        return Ok(false);
    }
    let mut height = band.total_h;
    for cell in &mut band.cells {
        // The cell fragment includes its trailing padding and border.
        // All of its own lines, floats, images and nested row groups
        // must agree on the break before the cell cursor can advance.
        let cut = find_safe_band_cut(
            std::slice::from_ref(cell),
            start,
            end,
            fresh,
            vertical,
            true,
            cell.inset_b1,
        );
        if cut <= start + 0.01 {
            for cell in &mut band.cells {
                cell.deferred = 0.;
            }
            return Ok(false);
        }
        cell.deferred = end - cut;
        if cell.deferred > 0. {
            height = height.max(
                cell.content_origin()
                    + cell.content.content_block_size
                    + cell.inset_b1
                    + cell.deferred,
            );
        }
    }
    if !height.is_finite() || height > VIRTUAL_BLOCK_EXTENT {
        return Err(Error::limit("Table fragments exceed the layout extent"));
    }
    band.total_h = height;
    band.row_offsets[0].1 = height;
    for cell in &mut band.cells {
        cell.band_b1 = height;
    }
    Ok(true)
}

/// Nested cells are emitted in row order. A rowspan couples every row
/// whose interior it overlaps, just as in find_band_end. Treat a tall
/// group as splittable even when its individual cells fit a page.
fn nested_row_bands(boxes: &[LayoutBox], vertical: bool) -> impl Iterator<Item = (f32, f32)> {
    let mut rows = boxes
        .iter()
        .filter(|b| b.kind == BoxKind::Cell)
        .map(move |b| {
            let (start, extent) = if vertical {
                (b.x, b.width)
            } else {
                (b.y, b.height)
            };
            (start, start + extent)
        })
        .peekable();
    std::iter::from_fn(move || {
        let (mut start, mut end) = rows.next()?;
        while let Some((a, b)) = rows.next_if(|&(a, b)| a < end - 0.01 && b > start + 0.01) {
            start = start.min(a);
            end = end.max(b);
        }
        Some((start, end - start))
    })
}

/// Largest cut in `(start, max_end]` that splits no line or image of any cell.
///
/// An item that begins at `start` and still does not fit either defers the band to the
/// next page (`allow_zero`, returning `start`) or is taken whole, because no later page
/// offers more room.
fn find_safe_band_cut(
    cells: &[BandCell],
    start: f32,
    max_end: f32,
    fresh: f32,
    vertical: bool,
    allow_zero: bool,
    trailing_inset: f32,
) -> f32 {
    if max_end <= start {
        return start;
    }
    let mut limit = max_end;
    loop {
        let previous = limit;
        let mut atomic_end = start;
        for cell in cells {
            if cell.band_b1 <= start || cell.band_b0 >= limit {
                continue;
            }
            let origin = cell.content_origin();
            let lines = cell.content.lines.iter().map(|line| {
                if vertical {
                    (line.x, line.width)
                } else {
                    (line.y, line.height)
                }
            });
            let images = cell
                .content
                .boxes
                .iter()
                .filter(|b| b.kind == BoxKind::Image)
                .map(|b| {
                    if vertical {
                        (b.x, b.width)
                    } else {
                        (b.y, b.height)
                    }
                });
            let rows = nested_row_bands(&cell.content.boxes, vertical)
                .filter(|&(_, extent)| extent <= fresh + 0.01);
            for (offset, extent) in lines.chain(images).chain(rows) {
                let item_start = origin + offset;
                let item_end = item_start + extent;
                if item_start >= limit - 0.01
                    || item_end <= limit.min(max_end - trailing_inset) + 0.01
                {
                    continue;
                }
                if item_start > start + 0.01 {
                    limit = item_start;
                } else if item_start >= start - 0.01 {
                    if allow_zero {
                        return start;
                    }
                    atomic_end = atomic_end.max(item_end);
                }
            }
        }
        if limit >= previous {
            // Nothing else restricted the page: consume the oversized item completely.
            return if limit >= max_end {
                limit.max(atomic_end)
            } else {
                limit
            };
        }
    }
}

#[derive(Clone, Copy)]
struct PhysRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

/// Map an inline `(start, size)` and block `(start, end)` range to page coordinates.
fn make_phys_rect(
    builder: &FlowBuilder<'_>,
    cont: &TableContinuation,
    inline: (f32, f32),
    block: (f32, f32),
) -> PhysRect {
    let block_size = (block.1 - block.0).max(0.0);
    if cont.vertical {
        PhysRect {
            x: if cont.rl {
                builder.page_w - builder.margin - block.1
            } else {
                builder.margin + block.0
            },
            y: builder.margin + inline.0,
            width: block_size,
            height: inline.1,
        }
    } else {
        PhysRect {
            x: builder.margin + inline.0,
            y: builder.margin + block.0,
            width: inline.1,
            height: block_size,
        }
    }
}

/// Emit one cell fragment. Only the first and last fragments carry the block-axis borders.
fn emit_cell_box(
    builder: &mut FlowBuilder<'_>,
    cont: &TableContinuation,
    cell: &CellSpec,
    rect: PhysRect,
    is_first: bool,
    is_last: bool,
) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let text_len = builder.source.text_len();
    let start = builder
        .source
        .start(cell.node)
        .unwrap_or(builder.last_offset)
        .min(text_len);
    let end = builder.source.end(cell.node).unwrap_or(start).min(text_len);
    // Collapsed tables draw their grid as one layer when the page is finished.
    let mut borders = if cont.collapse {
        [BorderSide::default(); 4]
    } else {
        cell.st.borders
    };
    let (side_start, side_end, _, _) = CollapsedGrid::physical_sides(cont.vertical, cont.rl);
    if !is_first {
        borders[side_start] = BorderSide::default();
    }
    if !is_last {
        borders[side_end] = BorderSide::default();
    }
    let compact = can_use_compact_border(borders);
    let (border_width, border_color) = compact.unwrap_or((0.0, 0));
    builder.push_box(LayoutBox {
        kind: BoxKind::Cell,
        node: cell.node,
        page: builder.page,
        resource: 0,
        start,
        end,
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
        border_width,
        background: cell.st.background,
        border_color,
        flags: 0,
    });
    if compact.is_none() {
        builder.emit_rect_borders(
            cell.node,
            builder.page,
            start,
            end,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            borders,
        );
    }
}

/// Append a cell-local line and its glyphs at the page position of `rect`.
fn emit_line(
    builder: &mut FlowBuilder<'_>,
    line: &Line,
    glyphs: &[Glyph],
    rect: PhysRect,
    vertical: bool,
) {
    let dx = rect.x - line.x;
    let dy = rect.y - line.y;
    let glyph_start = builder.glyphs.len();
    let mut start = usize::MAX;
    let mut end = 0usize;
    for source in &glyphs[line.glyph_start..line.glyph_start + line.glyph_count] {
        let mut glyph = *source;
        glyph.page = builder.page;
        glyph.x += dx;
        glyph.baseline += dy;
        if vertical {
            glyph.clip_left = rect.y;
            glyph.clip_right = rect.y + rect.height;
        } else {
            // Translate the actual cell corridor, not the shorter ink
            // extent of a left- or right-aligned line.
            glyph.clip_left += dx;
            glyph.clip_right += dx;
        }
        start = start.min(glyph.cluster_start);
        end = end.max(glyph.cluster_end);
        builder.last_offset = builder.last_offset.max(glyph.cluster_end);
        builder.glyphs.push(glyph);
    }
    if start == usize::MAX {
        start = line.start;
        end = line.end;
    }
    let text_len = builder.source.text_len();
    start = start.min(text_len);
    end = end.min(text_len);
    let page_idx = builder.current_page_index();
    let page = &mut builder.pages[page_idx];
    page.start = page.start.min(start);
    page.end = page.end.max(end);
    page.line_count += 1;
    builder.lines.push(Line {
        start,
        end,
        glyph_start,
        glyph_count: line.glyph_count,
        y: rect.y,
        page: builder.page,
        x: rect.x,
        width: rect.width,
        height: rect.height,
    });
}

/// Emit the part of `band` inside `slice` (band-local block range) at `page_b0`.
fn emit_band_slice(
    builder: &mut FlowBuilder<'_>,
    cont: &TableContinuation,
    band: &RowBand,
    slice: (f32, f32),
    page_b0: f32,
    collapsed_rows: &mut Vec<PlacedRow>,
) {
    let (slice_b0, slice_b1) = slice;
    let vertical = cont.vertical;
    builder.open_page_at(cont.grid.rows[band.row_start].node);
    let cap = if builder.allow_breaks {
        builder.block_capacity()
    } else {
        f32::INFINITY
    };
    let to_page = |pos: f32| (page_b0 + (pos - slice_b0)).min(cap);

    for bc in &band.cells {
        let frag_b0 = bc.band_b0.max(slice_b0);
        let frag_b1 = bc.band_b1.min(slice_b1);
        if frag_b1 <= frag_b0 + 1e-4 {
            continue;
        }
        let cell = &cont.grid.cells[bc.cell_idx];
        let mut rect = make_phys_rect(
            builder,
            cont,
            (bc.inline_start, bc.inline_size),
            (to_page(frag_b0), to_page(frag_b1)),
        );
        if !vertical
            && slice_b0 == 0.
            && slice_b1 >= band.total_h
            && page_b0 + frag_b1 <= cap
            && !cont.is_header(band)
        {
            let row = cont.grid_position + frag_b0;
            rect.y = builder.margin + page_b0 + row - cont.grid_position;
            rect.height = cont.grid_position + frag_b1 - row;
        }
        // Translate cell-local ink from exactly the origin used by its
        // border. Re-associating the grid offsets can move a half-pixel
        // baseline to the other side of a rounding boundary.
        let cell_top = rect.y;
        emit_cell_box(
            builder,
            cont,
            cell,
            rect,
            (frag_b0 - bc.band_b0).abs() < 0.05,
            (frag_b1 - bc.band_b1).abs() < 0.05,
        );

        let origin = bc.content_origin();
        let inline_origin = bc.inline_start + bc.inset_i0;
        let child_slice = (slice_b0, slice_b1 - bc.deferred);
        for child in &bc.content.boxes {
            emit_child_box(
                builder,
                cont,
                child,
                origin,
                inline_origin,
                child_slice,
                page_b0,
            );
        }

        // Each line belongs to the one slice that contains its start.
        let slice_end = if slice_b1 >= band.total_h - 0.01 {
            slice_b1 + 0.05
        } else {
            slice_b1 - bc.deferred - 0.01
        };
        for line in &bc.content.lines {
            let (offset, extent, inline_offset, inline_extent) = if vertical {
                (line.x, line.width, line.y, line.height)
            } else {
                (line.y, line.height, line.x, line.width)
            };
            let line_b0 = origin + offset;
            if line_b0 < slice_b0 - 0.01 || line_b0 >= slice_end {
                continue;
            }
            let block = page_b0 + (line_b0 - slice_b0);
            let mut rect = make_phys_rect(
                builder,
                cont,
                (inline_origin + inline_offset, inline_extent),
                (block, block + extent),
            );
            if !vertical {
                rect.y = cell_top + (origin - frag_b0) + offset;
                rect.height = extent;
            }
            let vertical_line = bc
                .content
                .glyphs
                .get(line.glyph_start)
                .is_some_and(|g| g.flags & crate::text::GLYPH_VERTICAL != 0);
            emit_line(builder, line, &bc.content.glyphs, rect, vertical_line);
        }
    }

    if cont.collapse {
        for (idx, &(row_b0, row_b1)) in band.row_offsets.iter().enumerate() {
            let frag_b0 = row_b0.max(slice_b0);
            let frag_b1 = row_b1.min(slice_b1);
            if frag_b1 > frag_b0 + 1e-4 {
                collapsed_rows.push(PlacedRow {
                    row: band.row_start + idx,
                    block_start: to_page(frag_b0),
                    block_end: to_page(frag_b1),
                    draw_start: (frag_b0 - row_b0).abs() < 0.05,
                    draw_end: (frag_b1 - row_b1).abs() < 0.05,
                });
            }
        }
    }
}

/// Emit the part of a cell's child box that falls inside `slice`.
///
/// Backgrounds and borders are clipped to the slice. An image is drawn once, on the page
/// that contains its start, and scaled down when it is taller than the space left there.
fn emit_child_box(
    builder: &mut FlowBuilder<'_>,
    cont: &TableContinuation,
    child: &LayoutBox,
    origin: f32,
    inline_origin: f32,
    slice: (f32, f32),
    page_b0: f32,
) {
    let (slice_b0, slice_b1) = slice;
    let (offset, extent, inline_offset, mut inline_extent) = if cont.vertical {
        (child.x, child.width, child.y, child.height)
    } else {
        (child.y, child.height, child.x, child.width)
    };
    let child_b0 = origin + offset;
    let child_b1 = child_b0 + extent;
    let (inline_capacity, block_capacity) = if cont.vertical {
        (builder.content_h, builder.content_w)
    } else {
        (builder.content_w, builder.content_h)
    };
    let block_start;
    let mut block_end;
    if child.kind == BoxKind::Image {
        if child_b0 < slice_b0 - 0.01 || child_b0 >= slice_b1 - 1e-4 {
            return;
        }
        block_start = page_b0 + (child_b0 - slice_b0).max(0.0);
        block_end = block_start + extent;
        if block_end > block_capacity && extent > 0.0 {
            block_end = block_capacity;
            inline_extent *= ((block_end - block_start) / extent).max(0.0);
        }
    } else {
        let clipped_b0 = child_b0.max(slice_b0);
        let clipped_b1 = child_b1.min(slice_b1);
        if clipped_b1 <= clipped_b0 + 1e-4 {
            return;
        }
        block_start = page_b0 + (clipped_b0 - slice_b0);
        block_end = (page_b0 + (clipped_b1 - slice_b0)).min(block_capacity);
    }
    let inline_start = inline_origin + inline_offset;
    let inline_size = inline_extent.min((inline_capacity - inline_start).max(0.0));
    let rect = make_phys_rect(
        builder,
        cont,
        (inline_start, inline_size),
        (block_start, block_end),
    );
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let text_len = builder.source.text_len();
    let mut out = *child;
    out.page = builder.page;
    out.start = out.start.min(text_len);
    out.end = out.end.min(text_len);
    out.x = rect.x;
    out.y = rect.y;
    out.width = rect.width;
    out.height = rect.height;
    builder.push_box(out);
}

/// A cell laid out before its row heights are known.
struct RawCell {
    cell_idx: usize,
    local_r: usize,
    rowspan: usize,
    inline_start: f32,
    inline_size: f32,
    inset_b0: f32,
    inset_b1: f32,
    inset_i0: f32,
    declared_block: Option<f32>,
    content: CellContent,
    baseline_shift: f32,
}

impl RawCell {
    /// Border-box block size required by content, baseline shift and declared height.
    fn needed_block(&self) -> f32 {
        let natural =
            self.inset_b0 + self.baseline_shift + self.content.content_block_size + self.inset_b1;
        self.declared_block.map_or(natural, |d| natural.max(d))
    }

    /// Content baseline measured from the cell's border-box start, for baseline-aligned cells.
    fn baseline(&self, align: VerticalAlign) -> Option<f32> {
        if matches!(
            align,
            VerticalAlign::Top | VerticalAlign::Middle | VerticalAlign::Bottom
        ) {
            return None;
        }
        self.content
            .first_baseline
            .or(self.content.fallback_baseline)
            .map(|baseline| self.inset_b0 + baseline)
    }
}

/// Lay out a coupled band of rows `[row_start..row_end)` in band-local coordinates.
fn build_row_band(
    builder: &FlowBuilder<'_>,
    cont: &TableContinuation,
    row_start: usize,
    row_end: usize,
    control: Option<&Control<'_>>,
) -> Result<RowBand> {
    let band_rows = row_end - row_start;
    let mut row_h = vec![0.0f32; band_rows];

    // Cells of one band sit side by side, so they share a single float budget.
    let live_floats = builder
        .floats
        .iter()
        .filter(|f| f.end_pos > builder.cursor_block + 0.01)
        .count();
    let float_budget = builder.float_budget.min(MAX_TABLE_FLOAT_CURSORS);
    let mut float_peak = live_floats;

    // 1. Lay out every cell whose origin row is inside `[row_start..row_end)`.
    let mut raw_cells = Vec::new();
    for ci in cont.grid.cells_starting_in(row_start..row_end) {
        let cell = &cont.grid.cells[ci];
        check_cancelled(control)?;
        let span_w: f32 = (cell.col..(cell.col + cell.colspan))
            .map(|k| cont.col_widths[k])
            .sum::<f32>()
            + cont.col_spacing * (cell.colspan.saturating_sub(1)) as f32;
        let (inset_b0, inset_b1, inset_i0, inset_i1) = cell_box_insets(cell, cont, span_w);
        let inner_inline = (span_w - inset_i0 - inset_i1).max(1.0);
        let content = layout_cell_content(
            builder,
            cell,
            inner_inline,
            cont.vertical,
            float_budget.saturating_sub(float_peak),
            control,
        )?;
        float_peak += content.float_peak;

        let decl_len = if cont.vertical {
            cell.st.width
        } else {
            cell.st.height
        };
        let declared_block = match decl_len {
            CssLength::Px(v) if v > 0.0 => Some(v + inset_b0 + inset_b1),
            CssLength::Percent(p) if p > 0.0 => cont
                .explicit_table_block
                .map(|tb| tb * p / 100.0 + inset_b0 + inset_b1),
            _ => None,
        };

        raw_cells.push(RawCell {
            cell_idx: ci,
            local_r: cell.row - row_start,
            rowspan: cell.rowspan.min(row_end - cell.row),
            inline_start: cont.col_starts[cell.col],
            inline_size: span_w,
            inset_b0,
            inset_b1,
            inset_i0,
            declared_block,
            content,
            baseline_shift: 0.0,
        });
    }

    // 2. Apply explicit row heights (`<tr style="height:...">` or `<tr style="width:...">` in vertical).
    for (height, row) in row_h.iter_mut().zip(&cont.grid.rows[row_start..row_end]) {
        if let Some(extent) = cont.explicit_table_block {
            *height = height.max(extent / cont.grid.rows.len() as f32);
        }
        let rst = builder.source.style(row.node);
        let rlen = if cont.vertical { rst.width } else { rst.height };
        match rlen {
            CssLength::Px(v) if v > 0.0 => *height = height.max(v),
            CssLength::Percent(p) if p > 0.0 => {
                if let Some(tb) = cont.explicit_table_block {
                    *height = height.max(tb * p / 100.0);
                }
            }
            _ => {}
        }
    }

    // 3. Per-row baseline alignment (`vertical-align: baseline | sub | super`).
    let mut first_row_baseline: Option<f32> = None;
    for lr in 0..band_rows {
        let align = |rc: &RawCell| cont.grid.cells[rc.cell_idx].st.vertical_align;
        // Raw cells keep the grid's row order.
        let first = raw_cells.partition_point(|rc| rc.local_r < lr);
        let last = raw_cells.partition_point(|rc| rc.local_r <= lr);
        let row_cells = &mut raw_cells[first..last];
        let row_baseline = row_cells
            .iter()
            .filter_map(|rc| rc.baseline(align(rc)))
            .reduce(f32::max);
        if lr == 0 {
            first_row_baseline = row_baseline;
        }
        let Some(row_baseline) = row_baseline else {
            continue;
        };
        for rc in row_cells {
            if let Some(baseline) = rc.baseline(align(rc)) {
                rc.baseline_shift = (row_baseline - baseline).max(0.0);
            }
        }
    }

    // 4. Single-row cell heights.
    for rc in &raw_cells {
        if rc.rowspan == 1 {
            row_h[rc.local_r] = row_h[rc.local_r].max(rc.needed_block());
        }
    }

    // 5. Spanning cell (`rowspan > 1`) height distribution.
    for rc in &raw_cells {
        if rc.rowspan <= 1 {
            continue;
        }
        let needed = rc.needed_block();
        let end_r = (rc.local_r + rc.rowspan).min(band_rows);
        let span_gap = cont.row_spacing * (end_r - rc.local_r).saturating_sub(1) as f32;
        let cur: f32 = row_h[rc.local_r..end_r].iter().sum::<f32>() + span_gap;
        if needed > cur {
            let deficit = needed - cur;
            row_h[end_r - 1] += deficit;
        }
    }

    // Ensure non-zero row height if a row has any cells or borders.
    for (height, row) in row_h.iter_mut().zip(&cont.grid.rows[row_start..row_end]) {
        if *height <= 0.0 {
            let rst = builder.source.style(row.node);
            *height = (rst.font_size * rst.line_height).max(1.0);
        }
    }

    // 6. Compute row offsets in band-local coordinates.
    let mut row_offsets = Vec::with_capacity(band_rows);
    let mut pos = 0.0f32;
    for (lr, &h) in row_h.iter().enumerate() {
        if lr > 0 {
            pos += cont.row_spacing;
        }
        row_offsets.push((pos, pos + h));
        pos += h;
    }
    let total_h = pos;
    // Also rejects infinite and NaN sizes, which could never be paginated.
    if !total_h.is_finite() || total_h > VIRTUAL_BLOCK_EXTENT {
        return Err(Error::limit("Table row exceeds the layout extent"));
    }

    // 7. Finalize each cell's vertical alignment shift (`top` / `middle` / `bottom` / `baseline`).
    let mut cells = Vec::with_capacity(raw_cells.len());
    for rc in raw_cells {
        let b0 = row_offsets[rc.local_r].0;
        let b1 = row_offsets[(rc.local_r + rc.rowspan).min(band_rows) - 1].1;
        let cell_h = b1 - b0;
        let inner_h = (cell_h - rc.inset_b0 - rc.inset_b1).max(0.0);
        let va = cont.grid.cells[rc.cell_idx].st.vertical_align;
        let content_shift = match va {
            VerticalAlign::Top => 0.0,
            VerticalAlign::Middle => ((inner_h - rc.content.content_block_size) * 0.5).max(0.0),
            VerticalAlign::Bottom => (inner_h - rc.content.content_block_size).max(0.0),
            VerticalAlign::Baseline | VerticalAlign::Sub | VerticalAlign::Super => {
                rc.baseline_shift
            }
        };
        cells.push(BandCell {
            cell_idx: rc.cell_idx,
            inline_start: rc.inline_start,
            inline_size: rc.inline_size,
            band_b0: b0,
            band_b1: b1,
            inset_b0: rc.inset_b0,
            inset_b1: rc.inset_b1,
            deferred: 0.,
            inset_i0: rc.inset_i0,
            content_shift,
            content: rc.content,
        });
    }

    Ok(RowBand {
        row_start,
        row_end,
        row_offsets,
        total_h,
        cells,
        first_row_baseline,
        float_peak,
    })
}

/// Lay out a cell's children in cell-local coordinates (block starts at 0.0, inline starts at 0.0).
fn layout_cell_content(
    builder: &FlowBuilder<'_>,
    cell: &CellSpec,
    inner_inline: f32,
    vertical: bool,
    float_budget: usize,
    control: Option<&Control<'_>>,
) -> Result<CellContent> {
    check_cancelled(control)?;

    let mut sub_cfg = builder.config.clone();
    sub_cfg.page.margin = 0.0;
    let orthogonal = vertical
        && cell.st.writing_mode == WritingMode::HorizontalTb
        && cell.st.writing_mode_declared;
    let inner_inline = if orthogonal && let CssLength::Px(w) = cell.st.width {
        w.max(1.)
    } else {
        inner_inline
    };
    if vertical && !orthogonal {
        sub_cfg.page.width = VIRTUAL_BLOCK_EXTENT;
        sub_cfg.page.height = inner_inline.max(1.0);
    } else {
        sub_cfg.page.width = inner_inline.max(1.0);
        sub_cfg.page.height = VIRTUAL_BLOCK_EXTENT;
    }

    // Borrow the parent's FlowSource cleanly via a lightweight sub-builder!
    let mut sub = builder.sub_builder(
        sub_cfg,
        if vertical && !orthogonal {
            WritingMode::VerticalLr
        } else {
            WritingMode::HorizontalTb
        },
    );
    sub.allow_breaks = false;
    sub.float_budget = float_budget;

    let mut nested_table_baseline: Option<f32> = None;
    let mut only_nested_table = false;

    let has_blk = sub.node_has_block_children(cell.node);
    if has_blk {
        let mut child = sub.source.first_child(cell.node);
        let mut inline_batch = Vec::new();
        let mut blk_count = 0usize;
        let mut saw_nested_table = false;
        while let Some(c) = child {
            if sub.contains_flow_blocks(c) {
                child = sub.source.first_child(c);
                continue;
            }
            let cst = sub.source.style(c).clone();
            let ckind = sub.source.kind(c);
            let is_blk = cst.display != CssDisplay::None
                && (matches!(
                    cst.display,
                    CssDisplay::Block
                        | CssDisplay::ListItem
                        | CssDisplay::Table
                        | CssDisplay::TableRow
                        | CssDisplay::TableHeaderGroup
                        | CssDisplay::TableRowGroup
                ) || ckind == NodeKind::Image
                    || cst.float_side != FloatSide::None);
            if is_blk {
                if !inline_batch.is_empty() {
                    let atoms = std::mem::take(&mut inline_batch);
                    sub.layout_inline_atoms(
                        cell.node,
                        &atoms,
                        0.0,
                        inner_inline,
                        &cell.st,
                        None,
                        control,
                    )?;
                }
                blk_count += 1;
                if cst.display == CssDisplay::Table || ckind == NodeKind::Table {
                    let tb_start = sub.cursor_block;
                    let bl = sub.layout_table(c, 0.0, inner_inline, &cst, control)?;
                    if blk_count == 1 {
                        saw_nested_table = true;
                        nested_table_baseline = bl.map(|b| tb_start + b);
                    }
                } else {
                    sub.layout_block_node(c, 0.0, inner_inline, control)?;
                }
            } else if cst.display != CssDisplay::None {
                sub.collect_inline_atoms(c, &mut inline_batch, control);
            }
            child = sub.next_in_flow(cell.node, c);
        }
        if !inline_batch.is_empty() {
            sub.layout_inline_atoms(
                cell.node,
                &inline_batch,
                0.0,
                inner_inline,
                &cell.st,
                None,
                control,
            )?;
        }
        only_nested_table = saw_nested_table && blk_count == 1;
    } else {
        sub.layout_inline_or_children(cell.node, 0.0, inner_inline, &cell.st, control)?;
    }

    // Adjust ruby `<rt>` annotation glyphs above base glyphs inside `<ruby>` elements.
    adjust_ruby_annotations(builder, &mut sub.glyphs);

    let content_block_size = sub
        .floats
        .iter()
        .fold(sub.cursor_block.max(0.0), |h, f| h.max(f.end_pos));
    // Out-of-flow lines contribute to the cell extent, not its first baseline.
    let in_flow = |mut node: usize| {
        while node != cell.node {
            if builder.source.style(node).float_side != FloatSide::None {
                return false;
            }
            let Some(parent) = builder.source.parent(node) else {
                break;
            };
            node = parent;
        }
        true
    };

    // Determine cell baseline for `vertical-align: baseline`.
    let first_baseline = if only_nested_table {
        nested_table_baseline
    } else if vertical {
        // In vertical writing mode, baseline is the central axis of the first column!
        sub.lines.first().map(|l| l.x + l.width * 0.5)
    } else {
        sub.glyphs
            .iter()
            .find(|g| {
                (g.flags & crate::text::GLYPH_HIDDEN) == 0
                    && !is_inside_rt(builder, g.node)
                    && in_flow(g.node)
            })
            .map(|g| g.baseline)
            .or_else(|| {
                sub.boxes
                    .iter()
                    .find(|b| b.kind == BoxKind::Image && in_flow(b.node))
                    .map(|img| img.y + img.height)
            })
            .or_else(|| (!sub.floats.is_empty()).then_some(content_block_size))
    };

    let fallback_baseline =
        if only_nested_table && first_baseline.is_none() && content_block_size > 0.0 {
            // Nested table with no baseline-aligned cell in row 0 falls back to inner bottom content edge.
            let inner_pad_b = sub
                .boxes
                .iter()
                .find(|b| b.kind == BoxKind::Cell)
                .map_or(0.0, |b| builder.source.style(b.node).padding[2].max(0.0));
            Some((content_block_size - inner_pad_b).max(0.0))
        } else {
            None
        };

    Ok(CellContent {
        lines: sub.lines,
        glyphs: sub.glyphs,
        boxes: sub.boxes,
        content_block_size,
        first_baseline,
        fallback_baseline,
        float_peak: sub.float_peak,
    })
}

fn is_inside_rt(builder: &FlowBuilder<'_>, mut node: usize) -> bool {
    let mut depth = 0;
    while depth < 16 {
        if let Some(name) = builder.source.name(node)
            && local_name(&name).eq_ignore_ascii_case("rt")
        {
            return true;
        }
        let Some(p) = builder.source.parent(node) else {
            break;
        };
        node = p;
        depth += 1;
    }
    false
}

fn adjust_ruby_annotations(builder: &FlowBuilder<'_>, glyphs: &mut [Glyph]) {
    let mut base_baseline: Option<f32> = None;
    let mut base_size: f32 = 14.0;
    for g in glyphs.iter_mut() {
        if is_inside_rt(builder, g.node) {
            if let Some(bb) = base_baseline {
                g.baseline = bb - base_size * 0.85;
            }
        } else if (g.flags & crate::text::GLYPH_HIDDEN) == 0 {
            base_baseline = Some(g.baseline);
            base_size = g.size;
        }
    }
}

/// One page's worth of lines taken from a [`FastCellCursor`].
struct FastSlice {
    inset_b0: f32,
    lines: Vec<Line>,
    glyphs: Vec<Glyph>,
}

/// Lay out one page slice of a huge single-text fixed-layout row. Returns `true` when
/// every cell has reached the end of its text.
fn step_fast_large_row(
    builder: &mut FlowBuilder<'_>,
    cont: &TableContinuation,
    fast: &mut FastLargeRow,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    let cap = builder.block_capacity();
    let row_start = builder.cursor_block;
    let avail = (cap - row_start).max(1.0);
    let is_first = !fast.started;
    fast.started = true;
    builder.open_page_at(cont.grid.rows[fast.row_idx].node);
    let mut slice_extent = 0.0f32;
    let mut slices = Vec::with_capacity(fast.cells.len());

    for cursor in &mut fast.cells {
        check_cancelled(control)?;
        if cursor.at >= cursor.end {
            slices.push(None);
            continue;
        }
        let cell = &cont.grid.cells[cursor.cell_idx];
        let inner_inline = (cursor.inline_size - cursor.inset_i0 - cursor.inset_i1).max(1.0);
        let inset_b0 = if is_first { cursor.inset_b0 } else { 0.0 };
        let chunk_end = cursor
            .at
            .saturating_add(FAST_ROW_CHUNK_BYTES)
            .min(cursor.end);
        let text =
            builder
                .source
                .text_slice_controlled(cursor.text_node, cursor.at, chunk_end, control);
        builder.take_source_error()?;
        if text.is_empty() {
            cursor.at = cursor.end;
            slices.push(None);
            continue;
        }
        let text_end = cursor.at + text.len();
        let mut config = builder.config.clone();
        config.page.margin = 0.0;
        config.page.width = inner_inline;
        config.page.height = VIRTUAL_BLOCK_EXTENT;
        let mut sub = builder.sub_builder(config, WritingMode::HorizontalTb);
        let atom = InlineAtom::Text(InlineRun {
            text,
            node: cursor.text_node,
            source_start: cursor.at,
            source_end: text_end,
            style: builder.source.style(cursor.text_node).clone(),
        });
        sub.layout_inline_atoms(
            cell.node,
            &[atom],
            0.0,
            inner_inline,
            &cell.st,
            None,
            control,
        )?;

        // The last line of a partial chunk may be incomplete, so the next chunk wraps it
        // again. The first line is always taken, which keeps the cursor moving.
        let complete = if text_end < cursor.end {
            sub.lines.len().saturating_sub(1)
        } else {
            sub.lines.len()
        };
        let fitting = sub
            .lines
            .iter()
            .take(complete)
            .take_while(|line| inset_b0 + line.y + line.height <= avail + 0.01)
            .count();
        let taken = fitting.max(1).min(sub.lines.len());
        let next = sub.lines.get(taken).map_or(text_end, |line| line.start);
        cursor.at = if next > cursor.at { next } else { text_end };
        let mut used = sub.lines[..taken]
            .last()
            .map_or(inset_b0, |line| inset_b0 + line.y + line.height);
        if cursor.at >= cursor.end {
            used += cursor.inset_b1;
        }
        slice_extent = slice_extent.max(used.min(avail));
        sub.lines.truncate(taken);
        slices.push(Some(FastSlice {
            inset_b0,
            lines: sub.lines,
            glyphs: sub.glyphs,
        }));
    }

    let finished = fast.cells.iter().all(|cursor| cursor.at >= cursor.end);
    if !finished {
        // Side borders and backgrounds of an unfinished row reach the page end.
        slice_extent = avail;
    }
    for (cursor, slice) in fast.cells.iter().zip(slices) {
        let cell = &cont.grid.cells[cursor.cell_idx];
        let rect = make_phys_rect(
            builder,
            cont,
            (cursor.inline_start, cursor.inline_size),
            (row_start, row_start + slice_extent),
        );
        emit_cell_box(builder, cont, cell, rect, is_first, finished);
        let Some(slice) = slice else {
            continue;
        };
        for line in &slice.lines {
            let block = row_start + slice.inset_b0 + line.y;
            let rect = make_phys_rect(
                builder,
                cont,
                (cursor.inline_start + cursor.inset_i0 + line.x, line.width),
                (block, block + line.height),
            );
            emit_line(builder, line, &slice.glyphs, rect, false);
        }
    }
    builder.cursor_block += slice_extent;
    Ok(finished)
}
