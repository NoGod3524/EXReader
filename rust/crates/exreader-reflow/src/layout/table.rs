// SPDX-License-Identifier: MIT

//! Full CSS 2.1 table formatting engine: grid extraction, column sizing,
//! separate and collapsed borders, cell vertical/baseline alignment, `<thead>`
//! repetition, multi-page row/cell/rowspan fragmentation, and streaming
//! checkpointable pagination.

pub(super) mod borders;
pub(super) mod sizing;
mod step;

use std::sync::Arc;

use exreader_core::document::{MAX_TREE_DEPTH, NodeKind, local_name};
use exreader_core::error::{Control, Error, Result, check_cancelled};

use crate::css::{BorderCollapse, ComputedStyle, CssDisplay, CssLength, VerticalAlign, share};
use crate::layout::{BoxKind, FlowBuilder, FlowCheckpoint, LayoutBox, border_width};
use crate::text::WritingMode;

pub(crate) use step::TableContinuation;

const MAX_TABLE_COLUMNS: usize = 64;
const MAX_TABLE_ROWS: usize = 4096;
const MAX_TABLE_CELLS: usize = 4096;
const MAX_TABLE_NESTING: usize = 8;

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
    pub(super) cols: Vec<ColSpec>,
    pub(super) rows: Vec<RowSpec>,
    pub(super) cells: Vec<CellSpec>,
    pub(super) slots: Vec<Vec<Option<usize>>>,
    pub(super) ncols: usize,
    pub(super) header_count: usize,
}

struct RowWalkFrame {
    next: Option<usize>,
    header: bool,
    group_node: Option<usize>,
}

impl TableGrid {
    pub(super) fn extract(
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
        // Rows stay in document order. Those of a leading `thead` repeat.
        let mut found: Vec<(usize, Option<usize>)> = Vec::new();
        let mut header_count = 0;

        // Walk descendants iteratively in document order to locate computed
        // `display: table-row` nodes even when wrapped inside ordinary containers,
        // while preserving row-group (`thead` / `tbody` / `tfoot`) membership and
        // skipping hidden/unprojected subtrees and nested tables.
        let mut stack = vec![RowWalkFrame {
            next: builder.source.first_child(table_node),
            header: false,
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
            let header = frame.header;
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
                                return Err(Error::limit(
                                    "Table column declarations exceed 64 columns",
                                ));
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
                            return Err(Error::limit(
                                "Table column declarations exceed 64 columns",
                            ));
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
                        return Err(Error::limit("Table column declarations exceed 64 columns"));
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
                    if found.len() >= MAX_TABLE_ROWS {
                        return Err(Error::limit("Table exceeds 4096 rows"));
                    }
                    if header && header_count == found.len() {
                        header_count += 1;
                    }
                    found.push((c, group_node));
                    // Stop descending once a row is collected so nested tables inside
                    // cells are never visited as part of the outer table.
                }
                _ => {
                    if kind != NodeKind::Table
                        && let Some(first) = builder.source.first_child(c)
                    {
                        if stack.len() >= MAX_TREE_DEPTH {
                            return Err(Error::limit("Table nesting depth exceeded"));
                        }
                        let group = matches!(
                            st.display,
                            CssDisplay::TableHeaderGroup | CssDisplay::TableRowGroup
                        );
                        stack.push(RowWalkFrame {
                            next: Some(first),
                            header: header || local.eq_ignore_ascii_case("thead"),
                            group_node: if group { Some(c) } else { group_node },
                        });
                    }
                }
            }
        }

        let nrows = found.len();
        let mut rows: Vec<RowSpec> = Vec::with_capacity(nrows);
        for group in found.chunk_by(|a, b| a.1.is_some() && a.1 == b.1) {
            let start = rows.len();
            rows.extend(group.iter().map(|&(node, group_node)| RowSpec {
                node,
                group_node,
                group_start: start,
                group_end: start + group.len(),
            }));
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
                    let colspan = parse_span(builder.source.attr(cn, "colspan").as_deref(), 1);
                    // The first free run which is wide enough takes the cell.
                    let mut free = ci;
                    while free < ci + colspan {
                        if slots[ri].get(free).is_some_and(Option::is_some) {
                            ci = free + 1;
                        }
                        free += 1;
                        if ci.saturating_add(colspan) > MAX_TABLE_COLUMNS {
                            return Err(Error::limit(
                                "Table column declarations exceed 64 columns",
                            ));
                        }
                    }
                    let rowspan = parse_span(builder.source.attr(cn, "rowspan").as_deref(), 1)
                        .min(nrows - ri);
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
            return Err(Error::limit("Table column declarations exceed 64 columns"));
        }
        for row_slots in &mut slots {
            row_slots.resize(max_cols, None);
        }

        Ok(Self {
            cols,
            rows,
            cells,
            slots,
            ncols: max_cols,
            header_count,
        })
    }
}

fn parse_span(attr: Option<&str>, default: usize) -> usize {
    attr.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}
