// SPDX-License-Identifier: MIT

//! CSS 2.1 §17.6.2 collapsed table border conflict resolution and border-layer emission.

use exreader_core::text::Direction;

use crate::css::{BorderSide, BorderStyle, ComputedStyle};
use crate::layout::{
    BOX_BORDER, BoxKind, FlowBuilder, LayoutBox, border_style_flags, border_width,
};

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

fn style_rank(style: BorderStyle) -> u8 {
    match style {
        BorderStyle::Double => 4,
        BorderStyle::Solid => 3,
        BorderStyle::Dashed => 2,
        BorderStyle::Dotted => 1,
        BorderStyle::None | BorderStyle::Hidden => 0,
    }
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
                let cw = c.side.width;
                let pw = prev.side.width;
                if (cw - pw).abs() > 1e-4 {
                    cw > pw
                } else {
                    let sr_c = style_rank(c.side.style);
                    let sr_p = style_rank(prev.side.style);
                    if sr_c != sr_p {
                        sr_c > sr_p
                    } else if c.origin != prev.origin {
                        c.origin < prev.origin
                    } else {
                        c.tie_rank < prev.tie_rank
                    }
                }
            }
        };
        if wins {
            best = Some(c);
        }
    }
    best.map_or_else(BorderSide::default, |b| b.side)
}

/// Part of a collapsed table row placed on the current page.
///
/// Block positions are relative to the page margin and advance along block progression.
/// `draw_start`/`draw_end` are false where a page break cuts the row.
#[derive(Debug, Clone, Copy)]
pub(super) struct PlacedRow {
    pub(super) row: usize,
    pub(super) block_start: f32,
    pub(super) block_end: f32,
    pub(super) draw_start: bool,
    pub(super) draw_end: bool,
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

    /// Maximum perpendicular half-border meeting vertex `(r, c)` along the row-boundary axis.
    fn vertex_col_half(&self, r: usize, c: usize) -> f32 {
        let mut w = 0.0f32;
        if r > 0 {
            w = w.max(border_width(self.col_edges[r - 1][c]) * 0.5);
        }
        if r < self.col_edges.len() {
            w = w.max(border_width(self.col_edges[r][c]) * 0.5);
        }
        w
    }

    /// Maximum perpendicular half-border meeting vertex `(r, c)` along the col-boundary axis.
    fn vertex_row_half(&self, r: usize, c: usize) -> f32 {
        let mut w = 0.0f32;
        if c > 0 {
            w = w.max(border_width(self.row_edges[r][c - 1]) * 0.5);
        }
        if c < self.row_edges[r].len() {
            w = w.max(border_width(self.row_edges[r][c]) * 0.5);
        }
        w
    }
}

/// Emit one collapsed border segment (`EXR_BOX_BORDER`, `border_width = 0`, `background = color`).
#[allow(clippy::too_many_arguments)]
pub(super) fn push_border_segment(
    builder: &mut FlowBuilder<'_>,
    table_node: usize,
    start: usize,
    end: usize,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    side: BorderSide,
    horizontal: bool,
) {
    if border_width(side) <= 0.0 || width <= 0.0 || height <= 0.0 {
        return;
    }
    let page_x0 = builder.margin;
    let page_y0 = builder.margin;
    let page_x1 = builder.page_w - builder.margin;
    let page_y1 = builder.page_h - builder.margin;
    let cx0 = left.max(page_x0);
    let cy0 = top.max(page_y0);
    let cx1 = (left + width).min(page_x1);
    let cy1 = (top + height).min(page_y1);
    let cw = cx1 - cx0;
    let ch = cy1 - cy0;
    if cw <= 0.0 || ch <= 0.0 {
        return;
    }
    // The renderer splits double rules. Only pre-split when a short
    // segment would make it infer the wrong axis from the aspect ratio.
    if side.style == BorderStyle::Double && horizontal != (cw >= ch) {
        let thickness = if horizontal { ch } else { cw };
        if thickness >= 3.0 {
            let t = (thickness / 3.0).floor().max(1.0);
            let rects = if horizontal {
                [(cx0, cy0, cw, t), (cx0, cy0 + ch - t, cw, t)]
            } else {
                [(cx0, cy0, t, ch), (cx0 + cw - t, cy0, t, ch)]
            };
            for (rx, ry, rw, rh) in rects {
                builder.push_box(LayoutBox {
                    kind: BoxKind::Block,
                    node: table_node,
                    page: builder.page,
                    resource: 0,
                    start,
                    end,
                    x: rx,
                    y: ry,
                    width: rw,
                    height: rh,
                    border_width: 0.0,
                    background: side.color,
                    border_color: 0,
                    flags: BOX_BORDER,
                });
            }
            return;
        }
    }
    builder.push_box(LayoutBox {
        kind: BoxKind::Block,
        node: table_node,
        page: builder.page,
        resource: 0,
        start,
        end,
        x: cx0,
        y: cy0,
        width: cw,
        height: ch,
        border_width: 0.0,
        background: side.color,
        border_color: 0,
        flags: BOX_BORDER | border_style_flags(side.style),
    });
}

/// Emit all collapsed border segments for the rows placed on one page.
///
/// `col_lines` holds the page-space inline coordinates of the `ncols + 1` column lines.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_collapsed_page_borders(
    builder: &mut FlowBuilder<'_>,
    collapsed: &CollapsedGrid,
    table_node: usize,
    col_lines: &[f32],
    placed_rows: &[PlacedRow],
    vertical: bool,
    rl: bool,
    start_off: usize,
    end_off: usize,
) {
    if col_lines.len() < 2 {
        return;
    }
    let (page_w, margin) = (builder.page_w, builder.margin);
    let to_phys_block = |pos: f32| {
        if vertical && rl {
            page_w - margin - pos
        } else {
            margin + pos
        }
    };
    // Segments are described by inline and block ranges; vertical modes swap the axes.
    let mut push = |inline: (f32, f32), block: (f32, f32), side: BorderSide, along_inline: bool| {
        let (inline_size, block_size) = (inline.1 - inline.0, block.1 - block.0);
        let (left, top, width, height) = if vertical {
            (block.0, inline.0, block_size, inline_size)
        } else {
            (inline.0, block.0, inline_size, block_size)
        };
        push_border_segment(
            builder,
            table_node,
            start_off,
            end_off,
            left,
            top,
            width,
            height,
            side,
            along_inline != vertical,
        );
    };

    let mut previous: Option<&PlacedRow> = None;
    for placed in placed_rows {
        let row = placed.row;
        let block_start = to_phys_block(placed.block_start);
        let block_end = to_phys_block(placed.block_end);
        // The previous row on this page already drew a shared boundary.
        let shared = previous.is_some_and(|prev| {
            prev.row + 1 == row
                && prev.draw_end
                && (prev.block_end - placed.block_start).abs() < 0.05
        });
        previous = Some(placed);

        let row_edge = |edge: usize, position: f32| {
            let sides = collapsed.row_edges[edge].iter().enumerate();
            sides.map(move |(c, &side)| {
                let half = border_width(side) * 0.5;
                let inline = (
                    col_lines[c] - collapsed.vertex_col_half(edge, c),
                    col_lines[c + 1] + collapsed.vertex_col_half(edge, c + 1),
                );
                (inline, (position - half, position + half), side)
            })
        };

        // 1. Row-start edge.
        if placed.draw_start && !shared {
            for (inline, block, side) in row_edge(row, block_start) {
                push(inline, block, side, true);
            }
        }

        // 2. Column boundaries, extended to the outer side of the row lines they meet.
        for (c, (&side, &line)) in collapsed.col_edges[row].iter().zip(col_lines).enumerate() {
            let half = border_width(side) * 0.5;
            let extend = |draw: bool, edge: usize| {
                if draw {
                    collapsed.vertex_row_half(edge, c)
                } else {
                    0.0
                }
            };
            let extend_start = extend(placed.draw_start, row);
            let extend_end = extend(placed.draw_end, row + 1);
            let block = if block_start <= block_end {
                (block_start - extend_start, block_end + extend_end)
            } else {
                (block_end - extend_end, block_start + extend_start)
            };
            push((line - half, line + half), block, side, false);
        }

        // 3. Row-end edge.
        if placed.draw_end {
            for (inline, block, side) in row_edge(row + 1, block_end) {
                push(inline, block, side, true);
            }
        }
    }
}
