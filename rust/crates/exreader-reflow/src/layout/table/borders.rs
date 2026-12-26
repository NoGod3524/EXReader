// SPDX-License-Identifier: MIT

//! CSS 2.1 §17.6.2 collapsed table border conflict resolution and border-layer emission.

use exreader_core::text::Direction;

use crate::css::{BorderSide, BorderStyle, ComputedStyle};
use crate::layout::{FlowBuilder, border_width};

use super::TableGrid;

/// Border precedence origin per CSS 2.1 §17.6.2.1 (smaller value wins).
const ORIGIN_CELL: u8 = 0;
const ORIGIN_ROW: u8 = 1;
const ORIGIN_ROW_GROUP: u8 = 2;
const ORIGIN_COL: u8 = 3;
const ORIGIN_COL_GROUP: u8 = 4;
const ORIGIN_TABLE: u8 = 5;

#[derive(Debug, Clone, Copy)]
struct BorderCandidate {
    side: BorderSide,
    origin: u8,
    tie_rank: u8,
}

fn pick_winner(candidates: &[BorderCandidate]) -> BorderSide {
    // 1. Any `hidden` border suppresses the entire edge immediately.
    if candidates
        .iter()
        .any(|c| c.side.style == BorderStyle::Hidden)
    {
        return BorderSide {
            width: 0.0,
            color: 0,
            style: BorderStyle::Hidden,
        };
    }
    let mut best: Option<BorderCandidate> = None;
    for &c in candidates {
        if border_width(c.side) <= 0.0 {
            continue;
        }
        let wins = match best {
            None => true,
            Some(prev) => {
                // Equal widths are decided by the origin and then by the
                // position, regardless of the line style.
                match c.side.width.total_cmp(&prev.side.width) {
                    std::cmp::Ordering::Equal => {
                        (c.origin, c.tie_rank) < (prev.origin, prev.tie_rank)
                    }
                    order => order.is_gt(),
                }
            }
        };
        if wins {
            best = Some(c);
        }
    }
    best.map_or_else(BorderSide::default, |b| b.side)
}

/// Resolved collapsed border grid for a table.
///
/// Logical axes:
/// - `row_edges[r][c]` lies between row `r - 1` and row `r` (`r in 0..=nrows`, `c in 0..ncols`).
/// - `col_edges[r][c]` lies between col `c - 1` and col `c` (`r in 0..nrows`, `c in 0..=ncols`).
#[derive(Debug, Clone)]
pub(super) struct CollapsedGrid {
    pub(super) row_edges: Vec<Vec<BorderSide>>,
    pub(super) col_edges: Vec<Vec<BorderSide>>,
    pub(super) outer_row_start_half: f32,
    pub(super) outer_row_end_half: f32,
    pub(super) outer_col_start_half: f32,
    pub(super) outer_col_end_half: f32,
}

impl CollapsedGrid {
    /// Physical border indices `(row_start, row_end, col_start, col_end)` into `[top=0, right=1, bottom=2, left=3]`.
    pub(super) fn physical_sides(vertical: bool, rl: bool) -> (usize, usize, usize, usize) {
        match (vertical, rl) {
            (false, _) => (0, 2, 3, 1), // row_start=top, row_end=bottom, col_start=left, col_end=right
            (true, true) => (1, 3, 0, 2), // row_start=right, row_end=left, col_start=top, col_end=bottom
            (true, false) => (3, 1, 0, 2), // row_start=left, row_end=right, col_start=top, col_end=bottom
        }
    }

    pub(super) fn resolve(
        grid: &TableGrid,
        builder: &FlowBuilder<'_>,
        table_st: &ComputedStyle,
        vertical: bool,
        rl: bool,
    ) -> Self {
        let nrows = grid.rows.len();
        let ncols = grid.ncols;
        let (p_rs, p_re, p_cs, p_ce) = Self::physical_sides(vertical, rl);
        let rtl_cols = !vertical && table_st.direction == Direction::Rtl;

        let mut row_edges = vec![vec![BorderSide::default(); ncols]; nrows + 1];
        let mut col_edges = vec![vec![BorderSide::default(); ncols + 1]; nrows];
        let mut cands = Vec::with_capacity(12);

        // Resolve row-boundary edges (between row r-1 and row r).
        for (r, edges) in row_edges.iter_mut().enumerate() {
            for (c, edge) in edges.iter_mut().enumerate() {
                // Suppress interior edges inside a rowspan cell.
                if r > 0
                    && r < nrows
                    && grid.slots[r][c].is_some()
                    && grid.slots[r - 1][c] == grid.slots[r][c]
                {
                    continue;
                }
                cands.clear();
                // Above / earlier row (row r - 1), its row-end edge.
                if r > 0 {
                    if let Some(ci) = grid.slots[r - 1][c] {
                        let cell = &grid.cells[ci];
                        if cell.row + cell.rowspan == r {
                            cands.push(BorderCandidate {
                                side: cell.st.borders[p_re],
                                origin: ORIGIN_CELL,
                                tie_rank: 0,
                            });
                        }
                    }
                    let row = &grid.rows[r - 1];
                    cands.push(BorderCandidate {
                        side: builder.source.style(row.node).borders[p_re],
                        origin: ORIGIN_ROW,
                        tie_rank: 0,
                    });
                    if let Some(gnode) = row.group_node
                        && row.group_end == r
                    {
                        cands.push(BorderCandidate {
                            side: builder.source.style(gnode).borders[p_re],
                            origin: ORIGIN_ROW_GROUP,
                            tie_rank: 0,
                        });
                    }
                }
                // Below / later row (row r), its row-start edge.
                if r < nrows {
                    if let Some(ci) = grid.slots[r][c] {
                        let cell = &grid.cells[ci];
                        if cell.row == r {
                            cands.push(BorderCandidate {
                                side: cell.st.borders[p_rs],
                                origin: ORIGIN_CELL,
                                tie_rank: 1,
                            });
                        }
                    }
                    let row = &grid.rows[r];
                    cands.push(BorderCandidate {
                        side: builder.source.style(row.node).borders[p_rs],
                        origin: ORIGIN_ROW,
                        tie_rank: 1,
                    });
                    if let Some(gnode) = row.group_node
                        && row.group_start == r
                    {
                        cands.push(BorderCandidate {
                            side: builder.source.style(gnode).borders[p_rs],
                            origin: ORIGIN_ROW_GROUP,
                            tie_rank: 1,
                        });
                    }
                }
                // Outer table top/bottom edges also involve col, colgroup, and table.
                if r == 0 || r == nrows {
                    let side_idx = if r == 0 { p_rs } else { p_re };
                    if let Some(col_spec) = grid.cols.get(c) {
                        if let Some(cn) = col_spec.col_node {
                            cands.push(BorderCandidate {
                                side: builder.source.style(cn).borders[side_idx],
                                origin: ORIGIN_COL,
                                tie_rank: 0,
                            });
                        }
                        if let Some(gn) = col_spec.group_node {
                            cands.push(BorderCandidate {
                                side: builder.source.style(gn).borders[side_idx],
                                origin: ORIGIN_COL_GROUP,
                                tie_rank: 0,
                            });
                        }
                    }
                    cands.push(BorderCandidate {
                        side: table_st.borders[side_idx],
                        origin: ORIGIN_TABLE,
                        tie_rank: 0,
                    });
                }
                *edge = pick_winner(&cands);
            }
        }

        // Resolve column-boundary edges (between col c-1 and col c).
        for (r, edges) in col_edges.iter_mut().enumerate() {
            for (c, edge) in edges.iter_mut().enumerate() {
                // Suppress interior edges inside a colspan cell.
                if c > 0
                    && c < ncols
                    && grid.slots[r][c].is_some()
                    && grid.slots[r][c - 1] == grid.slots[r][c]
                {
                    continue;
                }
                cands.clear();
                let left_tie = u8::from(rtl_cols);
                let right_tie = u8::from(!rtl_cols);

                // Earlier column (c - 1), its col-end edge.
                if c > 0 {
                    if let Some(ci) = grid.slots[r][c - 1] {
                        let cell = &grid.cells[ci];
                        if cell.col + cell.colspan == c {
                            cands.push(BorderCandidate {
                                side: cell.st.borders[p_ce],
                                origin: ORIGIN_CELL,
                                tie_rank: left_tie,
                            });
                        }
                    }
                    if let Some(col_spec) = grid.cols.get(c - 1) {
                        if let Some(cn) = col_spec.col_node {
                            cands.push(BorderCandidate {
                                side: builder.source.style(cn).borders[p_ce],
                                origin: ORIGIN_COL,
                                tie_rank: left_tie,
                            });
                        }
                        if let Some(gn) = col_spec.group_node
                            && col_spec.group_end == c
                        {
                            cands.push(BorderCandidate {
                                side: builder.source.style(gn).borders[p_ce],
                                origin: ORIGIN_COL_GROUP,
                                tie_rank: left_tie,
                            });
                        }
                    }
                }
                // Later column (c), its col-start edge.
                if c < ncols {
                    if let Some(ci) = grid.slots[r][c] {
                        let cell = &grid.cells[ci];
                        if cell.col == c {
                            cands.push(BorderCandidate {
                                side: cell.st.borders[p_cs],
                                origin: ORIGIN_CELL,
                                tie_rank: right_tie,
                            });
                        }
                    }
                    if let Some(col_spec) = grid.cols.get(c) {
                        if let Some(cn) = col_spec.col_node {
                            cands.push(BorderCandidate {
                                side: builder.source.style(cn).borders[p_cs],
                                origin: ORIGIN_COL,
                                tie_rank: right_tie,
                            });
                        }
                        if let Some(gn) = col_spec.group_node
                            && col_spec.group_start == c
                        {
                            cands.push(BorderCandidate {
                                side: builder.source.style(gn).borders[p_cs],
                                origin: ORIGIN_COL_GROUP,
                                tie_rank: right_tie,
                            });
                        }
                    }
                }
                // Outer left/right edges also involve row, rowgroup, and table.
                if c == 0 || c == ncols {
                    let side_idx = if c == 0 { p_cs } else { p_ce };
                    let row = &grid.rows[r];
                    cands.push(BorderCandidate {
                        side: builder.source.style(row.node).borders[side_idx],
                        origin: ORIGIN_ROW,
                        tie_rank: 0,
                    });
                    if let Some(gnode) = row.group_node {
                        cands.push(BorderCandidate {
                            side: builder.source.style(gnode).borders[side_idx],
                            origin: ORIGIN_ROW_GROUP,
                            tie_rank: 0,
                        });
                    }
                    cands.push(BorderCandidate {
                        side: table_st.borders[side_idx],
                        origin: ORIGIN_TABLE,
                        tie_rank: 0,
                    });
                }
                *edge = pick_winner(&cands);
            }
        }

        let outer_row_start_half = row_edges.first().map_or(0.0, |row| {
            row.iter().map(|b| border_width(*b)).fold(0.0f32, f32::max)
        }) * 0.5;
        let outer_row_end_half = row_edges.last().map_or(0.0, |row| {
            row.iter().map(|b| border_width(*b)).fold(0.0f32, f32::max)
        }) * 0.5;
        let outer_col_start_half = col_edges
            .iter()
            .map(|row| row.first().map_or(0.0, |b| border_width(*b)))
            .fold(0.0f32, f32::max)
            * 0.5;
        let outer_col_end_half = col_edges
            .iter()
            .map(|row| row.last().map_or(0.0, |b| border_width(*b)))
            .fold(0.0f32, f32::max)
            * 0.5;

        Self {
            row_edges,
            col_edges,
            outer_row_start_half,
            outer_row_end_half,
            outer_col_start_half,
            outer_col_end_half,
        }
    }

    /// Half-border insets `(row_start, row_end, col_start, col_end)` for a cell spanning `[r..r+rs, c..c+cs]`.
    pub(super) fn cell_insets(
        &self,
        r: usize,
        rs: usize,
        c: usize,
        cs: usize,
    ) -> (f32, f32, f32, f32) {
        let mut r_start = 0.0f32;
        let mut r_end = 0.0f32;
        for col in c..(c + cs).min(self.row_edges[0].len()) {
            r_start = r_start.max(border_width(self.row_edges[r][col]) * 0.5);
            r_end = r_end.max(border_width(self.row_edges[r + rs][col]) * 0.5);
        }
        let mut c_start = 0.0f32;
        let mut c_end = 0.0f32;
        for row in r..(r + rs).min(self.col_edges.len()) {
            c_start = c_start.max(border_width(self.col_edges[row][c]) * 0.5);
            c_end = c_end.max(border_width(self.col_edges[row][c + cs]) * 0.5);
        }
        (r_start, r_end, c_start, c_end)
    }
}
