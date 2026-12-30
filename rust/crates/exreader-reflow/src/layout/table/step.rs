// SPDX-License-Identifier: MIT

//! Row placement. A row group which fits a page moves as a whole. In a taller
//! group every cell continues on its own cursor, on one shared grid.
use super::borders::CollapsedGrid;
use super::sizing::column_edges;
use super::*;
use crate::layout::floats::{MAX_FLOATS, logical_sides};
use crate::layout::fragment::{Fragment, Probe, Slice, Unit};

/// Limit of the row and cell operations spent on splitting one table.
const MAX_FRAGMENT_WORK: usize = 64 * 1024 * 1024;

#[derive(Clone, Default)]
struct CellState {
    height: f32,
    baseline: f32,
    content_bottom: f32,
    content_height: f32,
    /// Offset of the content within a tall row.
    gap: f32,
    finished: bool,
    fragment: Option<Arc<Fragment>>,
    cursor: Option<Arc<FlowCheckpoint>>,
}

/// Position of a table within its rows, kept between pages.
#[derive(Clone)]
pub(crate) struct TableContinuation {
    grid: Arc<TableGrid>,
    collapsed: Option<Arc<CollapsedGrid>>,
    node: usize,
    x: f32,
    /// Leading edge of every column, and the trailing edge of the last one.
    columns: Vec<f32>,
    inline_spacing: f32,
    block_spacing: f32,
    min_height: f32,
    header_rows: usize,
    header_cells: usize,
    heights: Vec<f32>,
    positions: Vec<f32>,
    baselines: Vec<f32>,
    cells: Vec<CellState>,
    /// Current row group and its cells.
    row: usize,
    end: usize,
    first: usize,
    last: usize,
    measured: bool,
    fragmented: bool,
    consumed: f32,
    work: usize,
}

enum Step {
    Placed,
    /// The rest of the group belongs to the next page.
    Pause,
}

/// One cell of a tall row group on the page being assembled.
struct Trial {
    slice: Option<Slice>,
    gap: f32,
    finished: bool,
}

fn limit(message: &'static str) -> Error {
    Error::limit(message)
}

/// Check both the initial grid walk and each extra pass over displaced rows.
fn fragment_work(used: usize, extra: usize) -> Result<usize> {
    used.checked_add(extra)
        .filter(|&total| total <= MAX_FRAGMENT_WORK)
        .ok_or_else(|| limit("Table fragment work budget exceeded"))
}

impl TableContinuation {
    pub(crate) fn memory_size(&self) -> usize {
        size_of::<Self>()
            + (self.columns.capacity()
                + self.heights.capacity()
                + self.positions.capacity()
                + self.baselines.capacity())
                * size_of::<f32>()
            + self.cells.capacity() * size_of::<CellState>()
            + self
                .cells
                .iter()
                .map(|c| {
                    c.fragment.as_ref().map_or(0, |f| f.layout.memory_size())
                        + c.cursor
                            .as_deref()
                            .map_or(0, FlowBuilder::checkpoint_memory)
                })
                .sum::<usize>()
    }

    pub(crate) fn float_cursors(&self) -> usize {
        let cursors = self.cells.iter().filter_map(|c| c.cursor.as_deref());
        cursors.map(FlowCheckpoint::float_cursors).sum()
    }

    pub(crate) fn compact(&mut self) {
        for cell in &mut self.cells {
            if let Some(cursor) = &mut cell.cursor {
                Arc::make_mut(cursor).compact();
            }
        }
    }

    fn cell_width(&self, cell: &CellSpec) -> f32 {
        self.columns[cell.col + cell.colspan] - self.columns[cell.col] - self.inline_spacing
    }

    fn cell_height(&self, positions: &[f32], cell: &CellSpec) -> f32 {
        positions[cell.row + cell.rowspan] - positions[cell.row] - self.block_spacing
    }

    /// Half of the widest line on a row boundary of a collapsed grid.
    fn boundary(&self, row: usize) -> f32 {
        self.collapsed.as_ref().map_or(0., |grid| {
            grid.row_edges[row]
                .iter()
                .fold(0., |half: f32, edge| half.max(border_width(*edge) / 2.))
        })
    }

    fn header_height(&self) -> f32 {
        self.positions[self.header_rows] - self.positions[0]
    }

    fn repeats_header(&self, paged: bool) -> bool {
        paged && self.header_rows > 0 && self.row >= self.header_rows
    }

    /// Room a repeated header takes from every continuation page.
    fn header_room(&self) -> f32 {
        self.header_height() + self.boundary(0) + self.boundary(self.header_rows)
    }

    fn cell_inset(&self, index: usize) -> f32 {
        let (cell, state) = (&self.grid.cells[index], &self.cells[index]);
        let room = (self.cell_height(&self.positions, cell) - state.content_height).max(0.);
        match cell.st.vertical_align {
            VerticalAlign::Top => 0.,
            VerticalAlign::Middle => room / 2.,
            VerticalAlign::Bottom => room,
            _ => room.min((self.baselines[cell.row] - state.baseline).max(0.)),
        }
    }

    fn unit(&self, index: usize) -> Unit {
        let cell = &self.grid.cells[index];
        let inline = self.cell_width(cell);
        Unit {
            node: cell.node,
            inline,
            basis: inline,
            fixed: None,
            borders: self
                .collapsed
                .as_ref()
                .map(|grid| grid.cell_insets(cell.row, cell.rowspan, cell.col, cell.colspan))
                .map(|(start, end, left, right)| [start, right, end, left]),
        }
    }
}

/// Raised and lowered text still aligns its cell on the baseline.
fn on_baseline(cell: &CellSpec) -> bool {
    !matches!(
        cell.st.vertical_align,
        VerticalAlign::Top | VerticalAlign::Middle | VerticalAlign::Bottom
    )
}

impl FlowBuilder<'_> {
    /// Resolve the grid of a table in the content box of its frame. Returns
    /// the inline start and size it uses, or `None` without any cells.
    pub(in crate::layout) fn open_table(
        &mut self,
        node: usize,
        x: f32,
        width: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(f32, f32)>> {
        let grid = TableGrid::extract(self, node, control)?;
        if grid.ncols == 0 || grid.rows.is_empty() {
            return Ok(None);
        }
        let vertical = self.writing_mode.is_vertical();
        let collapsed = (st.border_collapse == BorderCollapse::Collapse).then(|| {
            let rl = self.writing_mode == WritingMode::VerticalRl;
            // The frame of the block leaves its border to the grid.
            let outer = self.source.style(node);
            Arc::new(CollapsedGrid::resolve(&grid, self, outer, vertical, rl))
        });
        let [inline_spacing, block_spacing] = if collapsed.is_some() {
            [0.; 2]
        } else if vertical {
            [st.border_spacing_v.max(0.), st.border_spacing.max(0.)]
        } else {
            [st.border_spacing.max(0.), st.border_spacing_v.max(0.)]
        };
        let count = grid.rows.len();
        let mut min_height = match if vertical { st.width } else { st.height } {
            CssLength::Px(v) => v.max(0.),
            CssLength::Percent(p) => share(p, self.flow_room()).max(0.),
            CssLength::Auto => 0.,
        };
        if min_height > 0. {
            min_height = (min_height - block_spacing * (count + 1) as f32).max(0.);
        }
        let (mut left, mut inline) = (x, width);
        if let Some(grid) = &collapsed {
            left += grid.outer_col_start_half;
            inline -= grid.outer_col_start_half + grid.outer_col_end_half;
            min_height = (min_height - grid.outer_row_start_half - grid.outer_row_end_half).max(0.);
        }
        let (shift, columns) = column_edges(
            self,
            &grid,
            st,
            inline,
            inline_spacing,
            collapsed.as_deref(),
            control,
        )?;
        left += shift;
        inline = columns.last().copied().unwrap_or(inline);
        let used = collapsed.as_ref().map_or((left, inline), |grid| {
            let (start, end) = (grid.outer_col_start_half, grid.outer_col_end_half);
            (left - start, inline + start + end)
        });
        let header_rows = grid.header_count;
        let header_cells = grid
            .cells
            .iter()
            .take_while(|c| c.row + c.rowspan <= header_rows)
            .count();
        self.table_resume = Some(TableContinuation {
            node,
            x: left,
            columns,
            inline_spacing,
            block_spacing,
            min_height,
            header_rows,
            header_cells,
            heights: vec![0.; count],
            positions: vec![0.; count + 1],
            baselines: vec![0.; count],
            cells: vec![CellState::default(); grid.cells.len()],
            grid: Arc::new(grid),
            collapsed,
            row: 0,
            end: 0,
            first: 0,
            last: 0,
            measured: false,
            fragmented: false,
            consumed: 0.,
            work: 0,
        });
        Ok(Some(used))
    }

    /// Place the next row group, or suspend the table for a new page.
    pub(in crate::layout) fn step_table(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        check_cancelled(control)?;
        let Some(mut table) = self.table_resume.take() else {
            return Ok(());
        };
        if table.row >= table.grid.rows.len() {
            return Ok(());
        }
        let step = if table.fragmented {
            self.split_rows(&mut table, control)
        } else {
            self.place_rows(&mut table, control)
        }?;
        if matches!(step, Step::Pause) {
            self.table_resume = Some(table);
            return self.advance_floats(control);
        }
        if table.row < table.grid.rows.len() {
            self.table_resume = Some(table);
        }
        Ok(())
    }

    /// The tallest group kept in one piece. Local contexts compare with the
    /// page of the flow they belong to, which later fragments can use.
    fn whole_group_room(&self, table: &TableContinuation) -> f32 {
        let room = self.flow_room().max(self.page_reference);
        if table.repeats_header(self.allow_breaks) {
            (room - table.header_room()).max(1.)
        } else {
            room
        }
    }

    fn cell_too_tall(&mut self) -> Error {
        self.unfit = true;
        limit("Table cell contains an item larger than a page")
    }

    fn measure_rows(
        &mut self,
        table: &mut TableContinuation,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let grid = Arc::clone(&table.grid);
        let room = self.whole_group_room(table);
        table.end = table.row + 1;
        table.last = table.first;
        while let Some(cell) = grid.cells.get(table.last).filter(|c| c.row < table.end) {
            table.end = table.end.max(cell.row + cell.rowspan);
            table.last += 1;
        }
        let vertical = self.writing_mode.is_vertical();
        let block = |st: &ComputedStyle| {
            if vertical { st.width } else { st.height }
        };
        let least = table.min_height / grid.rows.len() as f32;
        for row in table.row..table.end {
            let declared = match block(self.source.style(grid.rows[row].node)) {
                CssLength::Px(v) => v,
                CssLength::Percent(p) => share(p, table.min_height),
                CssLength::Auto => 0.,
            };
            table.heights[row] = table.heights[row].max(declared).max(least);
        }
        let cells = table.first..table.last;
        // Aligned groups need the exact height of cells which leave the page.
        let aligned = grid.cells[cells.clone()].iter().any(|c| {
            matches!(
                c.st.vertical_align,
                VerticalAlign::Middle | VerticalAlign::Bottom
            )
        });
        let sides = logical_sides(self.writing_mode);
        let mut tall = false;
        for i in cells.clone() {
            check_cancelled(control)?;
            let cell = &grid.cells[i];
            let unit = table.unit(i);
            let mut height;
            let mut fragment;
            if self.allow_breaks && !(aligned && tall) {
                let slice = self.flow_fragment(unit, None, room, 0., Probe::Normal, control)?;
                let Some(slice) = slice else {
                    return Err(self.cell_too_tall());
                };
                height = slice.fragment.as_ref().map_or(0., |f| f.block);
                fragment = slice.fragment;
                if !slice.finished {
                    if self.defer_tall_rows {
                        return Err(self.cell_too_tall());
                    }
                    if aligned {
                        fragment = self.flow_unit(unit, control)?;
                        height = fragment.as_ref().map_or(0., |f| f.block);
                        tall = true;
                    } else {
                        height = height.max(room + 1.);
                    }
                }
            } else {
                fragment = self.flow_unit(unit, control)?;
                height = fragment.as_ref().map_or(0., |f| f.block);
            }
            let inset = |side: usize| {
                let padding = cell.st.padding_pct[sides[side]]
                    .map_or(cell.st.padding[sides[side]], |p| share(p, unit.basis));
                padding.max(0.)
                    + unit.borders.map_or_else(
                        || border_width(cell.st.borders[sides[side]]),
                        |borders| borders[side],
                    )
            };
            let (before, after) = (inset(0), inset(2));
            let declared = match block(&cell.st) {
                CssLength::Px(v) => Some(v),
                CssLength::Percent(p) if table.min_height > 0. => Some(share(p, table.min_height)),
                _ => None,
            };
            if let Some(declared) = declared {
                height = height.max(declared + before + after);
            }
            let content = fragment.as_ref().map_or(0., |f| f.block);
            let end = self.source.end(cell.node).unwrap_or_default();
            self.last_offset = self.last_offset.max(end);
            let state = &mut table.cells[i];
            state.height = height;
            state.content_height = content;
            state.content_bottom = (content - after).max(0.);
            state.baseline = fragment
                .as_ref()
                .and_then(|f| f.baseline)
                .unwrap_or(state.content_bottom);
            if on_baseline(cell) {
                let baseline = &mut table.baselines[cell.row];
                *baseline = baseline.max(state.baseline);
            }
            state.fragment = fragment.map(Arc::new);
            if aligned && self.allow_breaks {
                if cell.rowspan == 1 {
                    table.heights[cell.row] = table.heights[cell.row].max(height);
                }
                let least: f32 = table.heights[table.row..table.end].iter().sum();
                tall |= height > room + 0.01 || least > room + 0.01;
            }
        }
        let shift = |table: &TableContinuation, i: usize| {
            let cell = &grid.cells[i];
            if on_baseline(cell) {
                (table.baselines[cell.row] - table.cells[i].baseline).max(0.)
            } else {
                0.
            }
        };
        for i in cells.clone() {
            let cell = &grid.cells[i];
            if cell.rowspan == 1 {
                let state = &table.cells[i];
                let needed = state.height.max(state.content_height + shift(table, i));
                table.heights[cell.row] = table.heights[cell.row].max(needed);
            }
        }
        for i in cells {
            let cell = &grid.cells[i];
            let rows = cell.row..cell.row + cell.rowspan;
            let total = table.block_spacing * (cell.rowspan - 1) as f32
                + table.heights[rows.clone()].iter().sum::<f32>();
            let state = &table.cells[i];
            let needed = state.height.max(state.content_height + shift(table, i));
            if total < needed {
                table.heights[rows.end - 1] += needed - total;
            }
        }
        // Accumulate positions globally to keep one common grid.
        for row in table.row..table.end {
            table.positions[row + 1] =
                table.positions[row] + table.heights[row] + table.block_spacing;
        }
        table.measured = true;
        Ok(())
    }

    fn place_rows(
        &mut self,
        table: &mut TableContinuation,
        control: Option<&Control<'_>>,
    ) -> Result<Step> {
        if !table.measured {
            let read = self.last_offset;
            self.measure_rows(table, control)?;
            let extent = table.positions[table.end] - table.positions[table.row]
                + table.boundary(table.row)
                + table.boundary(table.end)
                + table.block_spacing;
            if self.allow_breaks
                && !self.defer_tall_rows
                && extent > self.whole_group_room(table) + 0.01
            {
                self.last_offset = read;
                table.fragmented = true;
                table.consumed = 0.;
                for i in table.first..table.last {
                    let gap = table.cell_inset(i);
                    let state = &mut table.cells[i];
                    state.gap = gap;
                    state.finished = state.content_height < 0.001;
                    state.fragment = None;
                }
                return self.split_rows(table, control);
            }
        }
        let grid = Arc::clone(&table.grid);
        let height = table.positions[table.end] - table.positions[table.row];
        let header = if table.repeats_header(self.allow_breaks) {
            table.header_room()
        } else {
            0.
        };
        let mut paint_top = table.row == 0 || self.cursor_block <= self.margin;
        let lead = table.boundary(table.row) + table.block_spacing;
        let mut top = if paint_top { lead } else { 0. };
        let bottom = table.boundary(table.end);
        if !self.page_fits(self.cursor_block, height + top + bottom + header)? {
            return Ok(Step::Pause);
        }
        if self.cursor_block <= self.margin {
            paint_top = true;
        }
        self.open_page_at(grid.rows[table.row].node);
        if header > 0. && self.cursor_block <= self.margin + 0.001 {
            self.cursor_block += table.block_spacing;
            top = (top - table.block_spacing).max(0.);
            self.repeat_header(table, control)?;
        }
        self.cursor_block += top;
        let y = self.cursor_block;
        if self.page_baseline.is_none() {
            let opening = || (table.first..table.last).filter(|&i| grid.cells[i].row == table.row);
            let mut baseline = table.baselines[table.row];
            if !opening().any(|i| on_baseline(&grid.cells[i])) {
                for i in opening() {
                    baseline = baseline.max(table.cells[i].content_bottom + table.cell_inset(i));
                }
            }
            self.page_baseline = Some(y + baseline);
        }
        for i in table.first..table.last {
            let cell = &grid.cells[i];
            let inset = table.cell_inset(i);
            let at = [
                table.x + table.columns[cell.col],
                y + table.positions[cell.row] - table.positions[table.row],
            ];
            let extent = table.cell_height(&table.positions, cell);
            if let Some(fragment) = table.cells[i].fragment.take() {
                self.paste_cell(Arc::unwrap_or_clone(fragment), cell.node, at, extent, inset);
            }
        }
        let rows = table.row..table.end;
        let positions = table.positions.clone();
        self.paint_rows(table, rows, &positions, y, 0., height, paint_top);
        self.cursor_block += height;
        if table.end == grid.rows.len() {
            self.cursor_block += bottom;
        }
        self.finish_rows(table);
        Ok(Step::Placed)
    }

    fn finish_rows(&mut self, table: &mut TableContinuation) {
        for i in table.first..table.last {
            let end = self.source.end(table.grid.cells[i].node);
            self.last_offset = self.last_offset.max(end.unwrap_or_default());
            table.cells[i].cursor = None;
            table.cells[i].fragment = None;
        }
        table.row = table.end;
        table.first = table.last;
        table.measured = false;
        table.fragmented = false;
        table.consumed = 0.;
    }

    /// Lay out the header rows again at the top of a continuation page.
    fn repeat_header(
        &mut self,
        table: &TableContinuation,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if table.header_cells == 0 {
            return Ok(());
        }
        self.cursor_block += table.boundary(0);
        let y = self.cursor_block;
        for i in 0..table.header_cells {
            let cell = &table.grid.cells[i];
            if let Some(fragment) = self.flow_unit(table.unit(i), control)? {
                let at = [
                    table.x + table.columns[cell.col],
                    y + table.positions[cell.row] - table.positions[0],
                ];
                let extent = table.cell_height(&table.positions, cell);
                self.paste_cell(fragment, cell.node, at, extent, table.cell_inset(i));
            }
        }
        let height = table.header_height();
        let mut view = table.clone();
        (view.first, view.last) = (0, table.header_cells);
        view.fragmented = false;
        let positions = &table.positions;
        self.paint_rows(&view, 0..table.header_rows, positions, y, 0., height, true);
        self.cursor_block += height + table.boundary(table.header_rows);
        Ok(())
    }

    /// Widest half line on the boundaries of a tall group, or on the one
    /// which starts this fragment.
    fn fragment_border(table: &TableContinuation, offset: Option<f32>) -> f32 {
        (table.row..=table.end)
            .filter(|&row| {
                offset.is_none_or(|offset| {
                    let at = table.positions[row] - table.positions[table.row];
                    (at - offset).abs() < 0.001
                })
            })
            .fold(0., |half: f32, row| half.max(table.boundary(row)))
    }

    /// Continue every cell of a tall row group on this page.
    fn split_rows(
        &mut self,
        table: &mut TableContinuation,
        control: Option<&Control<'_>>,
    ) -> Result<Step> {
        let grid = Arc::clone(&table.grid);
        let count = grid.rows.len();
        let started = table.consumed > 0.;
        let paint_top = !started && (table.row == 0 || self.cursor_block <= self.margin);
        let mut top = if started {
            Self::fragment_border(table, Some(table.consumed))
        } else if paint_top {
            table.boundary(table.row) + table.block_spacing
        } else {
            0.
        };
        if !self.page_fits(self.cursor_block, 1.)? {
            return Ok(Step::Pause);
        }
        self.open_page_at(grid.rows[table.row].node);
        let bottom = Self::fragment_border(table, None);
        let repeat =
            table.repeats_header(self.allow_breaks) && self.cursor_block <= self.margin + 0.001;
        let header = if repeat {
            table.header_room() + if started { table.block_spacing } else { 0. }
        } else {
            0.
        };
        let budget = self.flow_bottom() - self.cursor_block - top - bottom - header;
        if budget < 1. {
            if self.cursor_block > self.margin + 0.01 {
                return Ok(Step::Pause);
            }
            self.unfit = true;
            return Err(limit("Table borders leave no row fragment extent"));
        }
        let cells = table.first..table.last;
        let operations = cells.len() + (table.end - table.row + 1) * (grid.ncols + 1);
        let mut work = fragment_work(table.work, operations)?;
        let mut heights = table.heights.clone();
        let mut positions = table.positions.clone();
        let origin = positions[table.row];
        let mut trials = Vec::with_capacity(cells.len());
        // Cells are visited in row order. Extending the last row of a cell only
        // moves later cells, and finished pages keep their coordinates.
        for i in cells.clone() {
            check_cancelled(control)?;
            let cell = &grid.cells[i];
            let state = &table.cells[i];
            let begin = positions[cell.row] - origin;
            let mut trial = Trial {
                slice: None,
                gap: 0.,
                finished: state.finished,
            };
            if state.finished || begin >= table.consumed + budget - 0.001 {
                trials.push(trial);
                continue;
            }
            if state.cursor.is_none() {
                trial.gap = (begin + state.gap - table.consumed).max(0.).min(budget);
            }
            if trial.gap + 0.01 < budget {
                let cursor = state.cursor.as_ref();
                let extent = budget - trial.gap;
                let y = self.cursor_block + trial.gap;
                let unit = table.unit(i);
                let mut postponed = false;
                let probe = Probe::SplitCell(&mut postponed);
                match self.flow_fragment_at(y, unit, cursor, extent, 0., probe, control)? {
                    Some(slice) => {
                        trial.finished = slice.finished;
                        trial.slice = Some(slice);
                    }
                    None if trial.gap > 0. || self.cursor_block > self.margin + 0.01 => {
                        if postponed && let Some((frame, parents)) = self.frames.split_last_mut() {
                            parents.last_mut().unwrap_or(frame).deferred_table_float = true;
                        }
                        trial.gap = budget;
                    }
                    None => return Err(self.cell_too_tall()),
                }
            }
            let used = trial
                .slice
                .as_ref()
                .and_then(|s| s.fragment.as_ref())
                .map_or(0., |f| f.block);
            let mut needed = table.consumed + trial.gap + used;
            if !trial.finished {
                needed = needed.max(table.consumed + budget + 1.);
            }
            let end = cell.row + cell.rowspan;
            let allotted = positions[end] - origin - table.block_spacing;
            if needed > allotted {
                work = fragment_work(work, table.end - end + 1)?;
                heights[end - 1] += needed - allotted;
                for row in end - 1..table.end {
                    positions[row + 1] = positions[row] + heights[row] + table.block_spacing;
                }
            }
            trials.push(trial);
        }
        let floats: usize = cells
            .clone()
            .zip(&trials)
            .filter(|(_, trial)| !trial.finished)
            .filter_map(|(i, trial)| {
                let next = trial.slice.as_ref().map(|slice| &slice.cursor);
                next.or(table.cells[i].cursor.as_ref())
            })
            .map(|cursor| cursor.float_cursors())
            .sum();
        if floats > MAX_FLOATS {
            return Err(limit("More than 128 floating cursors in table cells"));
        }
        let extent = positions[table.end] - origin;
        let height = (extent - table.consumed).max(0.).min(budget);
        let last = trials.iter().all(|t| t.finished) && table.consumed + height + 0.01 >= extent;
        if height < 0.001 && !last {
            return Err(limit("Table row fragment made no progress"));
        }
        if repeat {
            self.cursor_block += table.block_spacing;
            top = (top - table.block_spacing).max(0.);
            self.repeat_header(table, control)?;
        }
        self.cursor_block += top;
        let y = self.cursor_block;
        for (i, trial) in cells.zip(trials) {
            let cell = &grid.cells[i];
            let x = table.x + table.columns[cell.col];
            let begin = (positions[cell.row] - origin - table.consumed).max(0.);
            let end = (positions[cell.row + cell.rowspan]
                - origin
                - table.consumed
                - table.block_spacing)
                .min(height);
            let state = &mut table.cells[i];
            state.finished = trial.finished;
            let mut content = None;
            if let Some(slice) = trial.slice {
                self.last_offset = self.last_offset.max(slice.read);
                content = slice.fragment;
                state.cursor = Some(slice.cursor);
            }
            if trial.finished {
                state.cursor = None;
            }
            if end <= begin {
                continue;
            }
            let width = table.cell_width(cell);
            self.cell_box(cell.node, [x, y + begin], [width, end - begin], false);
            if let Some(mut fragment) = content {
                fragment
                    .layout
                    .boxes
                    .retain(|b| b.node != cell.node || b.kind != BoxKind::Cell);
                self.paste(fragment, cell.node, [x, y + trial.gap], 0., true);
            }
        }
        let rows = table.row..table.end;
        self.paint_rows(
            table,
            rows,
            &positions,
            y,
            table.consumed,
            height,
            paint_top,
        );
        table.heights = heights;
        table.positions = positions;
        table.work = work;
        table.consumed += height;
        self.cursor_block += height;
        if !last {
            return Ok(Step::Pause);
        }
        if table.end == count {
            self.cursor_block += table.boundary(table.end);
        }
        self.finish_rows(table);
        Ok(Step::Placed)
    }

    /// Copy the fragment of a whole cell and stretch its box over the row.
    fn paste_cell(
        &mut self,
        mut fragment: Fragment,
        node: usize,
        [x, y]: [f32; 2],
        extent: f32,
        inset: f32,
    ) {
        let vertical = self.writing_mode.is_vertical();
        let root = fragment
            .layout
            .boxes
            .iter()
            .find(|b| b.node == node && b.kind == BoxKind::Cell)
            .map(|b| (b.x, b.width, if vertical { b.height } else { b.width }));
        let block = if fragment.layout.writing_mode.is_vertical() == vertical {
            fragment.block
        } else {
            fragment.inline
        };
        let flipped = fragment.layout.writing_mode == WritingMode::VerticalRl;
        let from = if flipped { fragment.block } else { 0. };
        fragment
            .layout
            .boxes
            .retain(|b| b.node != node || b.kind != BoxKind::Cell);
        if let Some(page) = fragment.layout.pages.first() {
            self.open_page(page.start);
        }
        if let Some((left, across, width)) = root {
            let whole = !self.shares_borders(node);
            self.cell_box(node, [x, y], [width, extent], whole);
            // The box keeps the right edge of its fragment in a column.
            if self.writing_mode == WritingMode::VerticalRl
                && let Some(b) = self.boxes.last_mut()
            {
                b.x = left + (self.origin_x - y - block + from) - (extent - across);
            }
        }
        self.paste(fragment, node, [x, y], inset, true);
    }

    /// Append the box of a cell. `framed` boxes also represent a border which
    /// is equal on all sides.
    fn cell_box(&mut self, node: usize, at: [f32; 2], size: [f32; 2], framed: bool) {
        let background = self.source.style(node).background;
        let border = self.uniform_border(node).filter(|_| framed);
        self.note_inline(at[0] + size[0] - self.inline_end);
        self.flow_box(LayoutBox {
            kind: BoxKind::Cell,
            node,
            page: self.page,
            resource: usize::MAX,
            start: self.source.start(node).unwrap_or(self.last_offset),
            end: self.source.end(node).unwrap_or(self.last_offset),
            x: at[0],
            y: at[1],
            width: size[0],
            height: size[1],
            border_width: border.map_or(0., border_width),
            background,
            border_color: 0,
            flags: 0,
        });
    }

    /// Whether the lines around a cell belong to a collapsed grid.
    fn shares_borders(&self, cell: usize) -> bool {
        std::iter::successors(self.source.parent(cell), |&at| self.source.parent(at))
            .map(|at| self.source.style(at))
            .find(|st| st.display == CssDisplay::Table)
            .is_some_and(|st| st.border_collapse == BorderCollapse::Collapse)
    }

    /// Paint the part of a row group between `offset` and `offset + height`.
    #[allow(clippy::too_many_arguments)]
    fn paint_rows(
        &mut self,
        table: &TableContinuation,
        rows: std::ops::Range<usize>,
        positions: &[f32],
        y: f32,
        offset: f32,
        height: f32,
        top: bool,
    ) {
        let origin = positions[rows.start];
        if let Some(collapsed) = &table.collapsed {
            let lines = rows.start..=rows.end;
            for (row, position) in lines.clone().zip(&positions[lines]) {
                let at = position - origin - offset;
                let line = if table.fragmented {
                    y + at
                } else {
                    y + position - origin
                };
                if at < -0.001 || at > height + 0.001 || (row == rows.start && offset <= 0. && !top)
                {
                    continue;
                }
                for (column, edge) in collapsed.row_edges[row].iter().enumerate() {
                    let half = |r: usize, c: usize| border_width(collapsed.col_edges[r][c]) / 2.;
                    let (mut left, mut right) = (0_f32, 0_f32);
                    for r in [row.checked_sub(1), Some(row)].into_iter().flatten() {
                        if r < collapsed.col_edges.len() {
                            left = left.max(half(r, column));
                            right = right.max(half(r, column + 1));
                        }
                    }
                    let width = border_width(*edge);
                    let x = table.x + table.columns[column] - left;
                    let length = table.columns[column + 1] - table.columns[column] + left + right;
                    self.flow_edge(table.node, *edge, [x, line - width / 2.], [length, width]);
                }
            }
            for row in rows {
                let begin = (positions[row] - origin - offset).max(0.);
                let end = (positions[row + 1] - origin - offset).min(height);
                let (line, length) = if table.fragmented {
                    (y + begin, end - begin)
                } else {
                    (y + positions[row] - origin, table.heights[row])
                };
                if length <= 0. {
                    continue;
                }
                for (column, edge) in collapsed.col_edges[row].iter().enumerate() {
                    let width = border_width(*edge);
                    let x = table.x + table.columns[column] - width / 2.;
                    self.flow_edge(table.node, *edge, [x, line], [width, length]);
                }
            }
            return;
        }
        let sides = logical_sides(self.writing_mode);
        for i in table.first..table.last {
            let cell = &table.grid.cells[i];
            if !table.fragmented && self.uniform_border(cell.node).is_some() {
                continue;
            }
            let borders = sides.map(|side| cell.st.borders[side]);
            let [above, right, below, left] = borders.map(border_width);
            let x = table.x + table.columns[cell.col];
            let width = table.cell_width(cell);
            if !table.fragmented {
                let at = [x, y + positions[cell.row] - origin];
                let size = [width, table.cell_height(positions, cell)];
                self.flow_borders(cell.node, cell.st.borders, at, size);
                continue;
            }
            let begin = positions[cell.row] - origin - offset;
            let end = positions[cell.row + cell.rowspan] - origin - offset - table.block_spacing;
            let (low, high) = (begin.max(0.), end.min(height));
            if high <= low {
                continue;
            }
            let extent = high - low;
            if begin >= -0.001 {
                self.flow_edge(
                    cell.node,
                    borders[0],
                    [x, y + low],
                    [width, above.min(extent)],
                );
            }
            if end <= height + 0.001 {
                self.flow_edge(
                    cell.node,
                    borders[2],
                    [x, y + low.max(high - below)],
                    [width, below.min(extent)],
                );
            }
            self.flow_edge(cell.node, borders[3], [x, y + low], [left, extent]);
            self.flow_edge(
                cell.node,
                borders[1],
                [x + width - right, y + low],
                [right, extent],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_FRAGMENT_WORK, fragment_work, limit};

    #[test]
    fn extending_rows_checks_the_remaining_fragment_budget_before_reflow() {
        let initial = fragment_work(MAX_FRAGMENT_WORK - 9, 6).unwrap();
        assert_eq!(fragment_work(initial, 3), Ok(MAX_FRAGMENT_WORK));
        let exceeded = Err(limit("Table fragment work budget exceeded"));
        assert_eq!(fragment_work(initial, 4), exceeded);
        assert_eq!(fragment_work(MAX_FRAGMENT_WORK, 1), exceeded);
        assert_eq!(fragment_work(initial, usize::MAX), exceeded);
    }
}
