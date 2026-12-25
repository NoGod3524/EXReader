// SPDX-License-Identifier: MIT

//! CSS 2.1 table column sizing: fixed table layout, automatic intrinsic
//! min/max content measurement with real glyph shaping, column/colgroup specs,
//! colspan distribution, overconstrained scaling, and 1 px column floors.

use exreader_core::document::NodeKind;
use exreader_core::error::{Control, Result, Stage, check_cancelled};

use crate::css::{ComputedStyle, CssDisplay, CssLength, TableLayout};
use crate::layout::{FlowBuilder, InlineAtom, border_width};
use crate::text::{BOUNDARY_LINE, BidiAnalysis, text_analyze};

use super::TableGrid;
use super::borders::CollapsedGrid;

/// Compute `(min_content, max_content)` inline widths for an arbitrary subtree
/// inside a table cell using actual font shaping and line-break opportunities.
pub(in crate::layout) fn measure_node_intrinsic(
    builder: &FlowBuilder<'_>,
    node: usize,
    vertical: bool,
    control: Option<&Control<'_>>,
) -> Result<(f32, f32)> {
    check_cancelled(control)?;
    let _ = builder.source.prepare_node(node, control);
    let st = builder.source.style(node);
    if st.display == CssDisplay::None {
        return Ok((0.0, 0.0));
    }
    let kind = builder.source.kind(node);

    // Nested table: recursively compute its intrinsic min/max table width.
    if st.display == CssDisplay::Table || kind == NodeKind::Table {
        return measure_nested_table_intrinsic(builder, node, st, vertical, control);
    }

    // Image element: fixed px width wins; percentage width falls back to intrinsic size.
    if kind == NodeKind::Image {
        let (start, end) = if vertical { (0, 2) } else { (3, 1) };
        let size = [start, end].into_iter().fold(
            measure_image_intrinsic(builder, node, st, vertical),
            |size, side| {
                size + st.margin[side].max(0.)
                    + st.padding[side].max(0.)
                    + border_width(st.borders[side])
            },
        );
        return Ok((size, size));
    }

    // Block container with explicit px inline size.
    let (pad_start, pad_end, bord_start, bord_end, decl_inline) = if vertical {
        (
            st.padding[0].max(0.0),
            st.padding[2].max(0.0),
            border_width(st.borders[0]),
            border_width(st.borders[2]),
            st.height,
        )
    } else {
        (
            st.padding[3].max(0.0),
            st.padding[1].max(0.0),
            border_width(st.borders[3]),
            border_width(st.borders[1]),
            st.width,
        )
    };
    let insets = pad_start + pad_end + bord_start + bord_end;

    // For a cell itself we measure its children without applying the cell's own width/insets
    // (the caller adds cell insets and handles cell declared widths separately).
    let is_cell = st.display == CssDisplay::TableCell || kind == NodeKind::Cell;
    let is_block = !is_cell
        && matches!(
            st.display,
            CssDisplay::Block | CssDisplay::ListItem | CssDisplay::InlineBlock
        );

    let (mut child_min, mut child_max) = if builder.node_has_block_children(node) {
        let mut cmin = 0.0f32;
        let mut cmax = 0.0f32;
        let mut inline_batch = Vec::new();
        let mut c = builder.source.first_child(node);
        while let Some(ci) = c {
            if builder.contains_flow_blocks(ci) {
                c = builder.source.first_child(ci);
                continue;
            }
            let cst = builder.source.style(ci);
            let is_blk = cst.display != CssDisplay::None
                && (matches!(
                    cst.display,
                    CssDisplay::Block
                        | CssDisplay::ListItem
                        | CssDisplay::Table
                        | CssDisplay::TableRow
                        | CssDisplay::TableHeaderGroup
                        | CssDisplay::TableRowGroup
                ) || builder.source.kind(ci) == NodeKind::Image);
            if is_blk {
                if !inline_batch.is_empty() {
                    let (imin, imax) = measure_paragraph_intrinsic(
                        builder,
                        Some(node),
                        &inline_batch,
                        st,
                        vertical,
                        control,
                    )?;
                    cmin = cmin.max(imin);
                    cmax = cmax.max(imax);
                    inline_batch.clear();
                }
                let (bmin, bmax) = measure_node_intrinsic(builder, ci, vertical, control)?;
                cmin = cmin.max(bmin);
                cmax = cmax.max(bmax);
            } else if cst.display != CssDisplay::None {
                builder.collect_inline_atoms(ci, &mut inline_batch, control);
            }
            c = builder.next_in_flow(node, ci);
        }
        if !inline_batch.is_empty() {
            let (imin, imax) = measure_paragraph_intrinsic(
                builder,
                Some(node),
                &inline_batch,
                st,
                vertical,
                control,
            )?;
            cmin = cmin.max(imin);
            cmax = cmax.max(imax);
        }
        (cmin, cmax)
    } else {
        let mut atoms = Vec::new();
        builder.collect_inline_atoms(node, &mut atoms, control);
        measure_paragraph_intrinsic(builder, Some(node), &atoms, st, vertical, control)?
    };

    if is_block {
        if let CssLength::Px(px) = decl_inline {
            let fixed = px.max(0.0);
            child_min = child_min.max(fixed);
            child_max = fixed.max(child_min);
        }
        let m_inline = if vertical {
            st.margin[0].max(0.0) + st.margin[2].max(0.0)
        } else {
            st.margin[1].max(0.0) + st.margin[3].max(0.0)
        };
        Ok((child_min + insets + m_inline, child_max + insets + m_inline))
    } else {
        Ok((child_min, child_max))
    }
}

// Percentages have no basis until the columns are allocated.
fn measure_image_intrinsic(
    builder: &FlowBuilder<'_>,
    node: usize,
    st: &ComputedStyle,
    vertical: bool,
) -> f32 {
    let mut fixed = st.clone();
    for length in [
        &mut fixed.width,
        &mut fixed.height,
        &mut fixed.max_width,
        &mut fixed.max_height,
    ] {
        if matches!(length, CssLength::Percent(_)) {
            *length = CssLength::Auto;
        }
    }
    let unbounded = f32::INFINITY;
    builder
        .image_size(node, &fixed, vertical, unbounded, unbounded, unbounded)
        .inline
}

fn measure_nested_table_intrinsic(
    builder: &FlowBuilder<'_>,
    table_node: usize,
    table_st: &ComputedStyle,
    vertical: bool,
    control: Option<&Control<'_>>,
) -> Result<(f32, f32)> {
    let grid = TableGrid::extract(builder, table_node)?;
    if grid.ncols == 0 || grid.rows.is_empty() {
        return Ok((0.0, 0.0));
    }
    let collapse = table_st.border_collapse == crate::css::BorderCollapse::Collapse;
    let collapsed = collapse.then(|| {
        CollapsedGrid::resolve(
            &grid,
            builder,
            table_st,
            vertical,
            table_st.writing_mode == crate::text::WritingMode::VerticalRl,
        )
    });
    let (col_min, col_max, extras) = compute_intrinsic_column_bounds(
        builder,
        &grid,
        table_st,
        collapsed.as_ref(),
        vertical,
        control,
    )?;
    let sum_min: f32 = col_min.iter().sum::<f32>() + extras;
    let sum_max: f32 = col_max.iter().sum::<f32>() + extras;
    let decl = if vertical {
        table_st.height
    } else {
        table_st.width
    };
    if let CssLength::Px(px) = decl {
        let v = (px + table_frame(table_st, vertical)).max(sum_min);
        return Ok((v, v));
    }
    Ok((sum_min, sum_max))
}

pub(in crate::layout) fn measure_inline_atoms_intrinsic(
    builder: &FlowBuilder<'_>,
    atoms: &[InlineAtom],
    block_st: &ComputedStyle,
    vertical: bool,
    control: Option<&Control<'_>>,
) -> Result<(f32, f32)> {
    measure_paragraph_intrinsic(builder, None, atoms, block_st, vertical, control)
}

fn measure_paragraph_intrinsic(
    builder: &FlowBuilder<'_>,
    owner: Option<usize>,
    atoms: &[InlineAtom],
    block_st: &ComputedStyle,
    vertical: bool,
    control: Option<&Control<'_>>,
) -> Result<(f32, f32)> {
    if atoms.is_empty() {
        return Ok((0.0, 0.0));
    }
    // Build paragraph text and shape all runs identically to layout_inline_atoms so
    // Arabic ligatures, fallback fonts, combining marks, CJK breaks and soft hyphens
    // produce exact glyph advances.
    let mut para_text = String::new();
    let mut atom_ranges: Vec<(usize, usize, &InlineAtom)> = Vec::with_capacity(atoms.len());
    for atom in atoms {
        let p0 = para_text.len();
        match atom {
            InlineAtom::Text(run) => para_text.push_str(&run.text),
            InlineAtom::Combined { text, .. } => para_text.push_str(text),
            InlineAtom::Image { .. } => para_text.push('\u{fffc}'),
            InlineAtom::Break { .. } => para_text.push('\n'),
        }
        atom_ranges.push((p0, para_text.len(), atom));
    }
    if para_text.is_empty() {
        return Ok((0.0, 0.0));
    }
    let boundaries = text_analyze(&para_text)?;
    let bidi = BidiAnalysis::analyze(&para_text, block_st.direction)?;
    let mut items = Vec::with_capacity(para_text.chars().count());
    let mut scalar_idx = 0usize;
    for (p_start, p_end, atom) in atom_ranges {
        match atom {
            InlineAtom::Break { node, offset } => {
                items.push(crate::layout::PlacedGlyphItem {
                    provider_break: None,
                    changed_spelling: false,
                    kern: 0.0,
                    glyph: crate::text::Glyph {
                        start: *offset,
                        end: *offset,
                        codepoint: u32::from(b'\n'),
                        glyph: 0,
                        x: 0.0,
                        baseline: 0.0,
                        advance: 0.0,
                        size: block_st.font_size,
                        page: 0,
                        node: *node,
                        color: 0,
                        flags: 0,
                        clip_left: 0.0,
                        clip_right: 0.0,
                        line_height: 0.0,
                        cluster_start: *offset,
                        cluster_end: *offset,
                        boundaries: u32::from(BOUNDARY_LINE),
                        font_index: 0,
                        offset_x: 0.0,
                        offset_y: 0.0,
                        bidi_level: 0,
                    },
                    break_ok: true,
                    mandatory_break: true,
                    is_space: false,
                    no_start: false,
                    no_end: false,
                    style_lang: String::new(),
                    style_hyphens: crate::css::HyphensMode::None,
                    image_box: None,
                });
                scalar_idx += 1;
            }
            InlineAtom::Image { node, style, .. } => {
                let adv = measure_image_intrinsic(builder, *node, style, vertical);
                items.push(crate::layout::PlacedGlyphItem {
                    provider_break: None,
                    changed_spelling: false,
                    kern: 0.0,
                    glyph: crate::text::Glyph {
                        start: 0,
                        end: 0,
                        codepoint: 0xfffc,
                        glyph: 0,
                        x: 0.0,
                        baseline: 0.0,
                        advance: adv,
                        size: style.font_size,
                        page: 0,
                        node: *node,
                        color: 0,
                        flags: 0,
                        clip_left: 0.0,
                        clip_right: 0.0,
                        line_height: 0.0,
                        cluster_start: 0,
                        cluster_end: 0,
                        boundaries: u32::from(BOUNDARY_LINE),
                        font_index: 0,
                        offset_x: 0.0,
                        offset_y: 0.0,
                        bidi_level: 0,
                    },
                    break_ok: true,
                    mandatory_break: false,
                    is_space: false,
                    no_start: false,
                    no_end: false,
                    style_lang: String::new(),
                    style_hyphens: crate::css::HyphensMode::None,
                    image_box: None,
                });
                scalar_idx += 1;
            }
            InlineAtom::Combined { text, style, .. } => {
                let em = style.font_size;
                items.push(crate::layout::PlacedGlyphItem {
                    provider_break: None,
                    changed_spelling: false,
                    kern: 0.0,
                    glyph: crate::text::Glyph {
                        start: 0,
                        end: 0,
                        codepoint: 0,
                        glyph: 0,
                        x: 0.0,
                        baseline: 0.0,
                        advance: em,
                        size: em,
                        page: 0,
                        node: 0,
                        color: 0,
                        flags: 0,
                        clip_left: 0.0,
                        clip_right: 0.0,
                        line_height: 0.0,
                        cluster_start: 0,
                        cluster_end: 0,
                        boundaries: u32::from(BOUNDARY_LINE),
                        font_index: 0,
                        offset_x: 0.0,
                        offset_y: 0.0,
                        bidi_level: 0,
                    },
                    break_ok: true,
                    mandatory_break: false,
                    is_space: false,
                    no_start: false,
                    no_end: false,
                    style_lang: String::new(),
                    style_hyphens: crate::css::HyphensMode::None,
                    image_box: None,
                });
                scalar_idx += text.chars().count();
            }
            InlineAtom::Text(run) => {
                let run_slice = &para_text[p_start..p_end];
                let run_scalars = run_slice.chars().count();
                builder.shape_inline_run(
                    run,
                    p_start,
                    &para_text,
                    &boundaries,
                    &bidi,
                    scalar_idx,
                    vertical,
                    &mut items,
                    control,
                )?;
                scalar_idx += run_scalars;
            }
        }
    }

    // Compute min_content (widest unbreakable segment) and max_content (widest line between
    // mandatory breaks, stripping leading/trailing collapsible spaces).
    // Account for the first line exactly once in both measurements. An
    // inline prefix measured to place a float is not a new paragraph.
    let mut indent = owner.map_or(0., |node| {
        if builder.title_root(node).is_some() {
            return 0.;
        }
        if !block_st.text_indent_declared
            && builder.source.kind(node) == NodeKind::Paragraph
            && para_text
                .chars()
                .any(|c| matches!(c as u32,0x3400..=0x9fff|0xf900..=0xfaff|0x20000..=0x3347f))
        {
            return block_st.font_size * 2.;
        }
        block_st.text_indent.max(0.)
    });
    let mut min_w = 0.0f32;
    let mut max_w = 0.0f32;
    let mut cur_line = 0.0f32;
    let mut pending_space = 0.0f32;
    let mut line_started = false;
    let mut cur_word = 0.0f32;

    for (idx, it) in items.iter().enumerate() {
        if it.mandatory_break {
            min_w = min_w.max(cur_word);
            max_w = max_w.max(cur_line);
            cur_word = 0.0;
            cur_line = 0.0;
            pending_space = 0.0;
            line_started = false;
            continue;
        }
        // Soft hyphen U+00AD is invisible unless broken at; it provides a break opportunity.
        if it.glyph.codepoint == 0x00ad {
            min_w = min_w.max(cur_word);
            cur_word = 0.0;
            continue;
        }
        let adv = it.glyph.advance + it.kern;
        if it.is_space {
            min_w = min_w.max(cur_word);
            cur_word = 0.0;
            if line_started {
                pending_space += adv;
            }
            continue;
        }
        if idx > 0 && it.break_ok && !it.no_start && !items[idx - 1].no_end {
            min_w = min_w.max(cur_word);
            cur_word = 0.0;
        }
        if line_started {
            cur_line += pending_space;
            pending_space = 0.0;
        }
        if !line_started {
            cur_line += indent;
            cur_word += indent;
            indent = 0.;
        }
        line_started = true;
        cur_line += adv;
        cur_word += adv;
    }
    min_w = min_w.max(cur_word);
    max_w = max_w.max(cur_line);
    Ok((min_w, max_w))
}

fn cell_inline_insets(
    cell: &super::CellSpec,
    collapsed: Option<&CollapsedGrid>,
    vertical: bool,
) -> f32 {
    let (p0, p1, b0, b1) = if vertical {
        (
            cell.st.padding[0].max(0.0),
            cell.st.padding[2].max(0.0),
            border_width(cell.st.borders[0]),
            border_width(cell.st.borders[2]),
        )
    } else {
        (
            cell.st.padding[3].max(0.0),
            cell.st.padding[1].max(0.0),
            border_width(cell.st.borders[3]),
            border_width(cell.st.borders[1]),
        )
    };
    if let Some(cg) = collapsed {
        let (_, _, cs, ce) = cg.cell_insets(cell.row, cell.rowspan, cell.col, cell.colspan);
        p0 + p1 + cs + ce
    } else {
        p0 + p1 + b0 + b1
    }
}

// Declared table widths include column spacing. In the separate border
// model the containing cell must additionally accommodate both sides of
// the table's own padding and borders.
pub(in crate::layout) fn table_frame(style: &ComputedStyle, vertical: bool) -> f32 {
    if style.border_collapse == crate::css::BorderCollapse::Collapse {
        return 0.;
    }
    let edges = if vertical { [0, 2] } else { [3, 1] };
    edges
        .into_iter()
        .map(|i| style.padding[i].max(0.) + border_width(style.borders[i]))
        .sum()
}

fn table_inline_extras(
    grid: &TableGrid,
    table_st: &ComputedStyle,
    collapsed: Option<&CollapsedGrid>,
    vertical: bool,
) -> (f32, f32) {
    if let Some(cg) = collapsed {
        (0.0, cg.outer_col_start_half + cg.outer_col_end_half)
    } else {
        let col_spacing = if vertical {
            table_st.border_spacing_v
        } else {
            table_st.border_spacing
        }
        .max(0.0);
        let extra = table_frame(table_st, vertical) + col_spacing * (grid.ncols as f32 + 1.0);
        (col_spacing, extra)
    }
}

fn compute_intrinsic_column_bounds(
    builder: &FlowBuilder<'_>,
    grid: &TableGrid,
    table_st: &ComputedStyle,
    collapsed: Option<&CollapsedGrid>,
    vertical: bool,
    control: Option<&Control<'_>>,
) -> Result<(Vec<f32>, Vec<f32>, f32)> {
    let ncols = grid.ncols;
    let (col_spacing, extras) = table_inline_extras(grid, table_st, collapsed, vertical);
    let mut col_min = vec![0.0f32; ncols];
    let mut col_max = vec![0.0f32; ncols];
    let total_cells = grid.cells.len().max(1) as u64;

    // Pass 1: single-column cells.
    for (ci, cell) in grid.cells.iter().enumerate() {
        if let Some(ctrl) = control {
            ctrl.poll(Stage::Layout, ci as u64, total_cells)?;
        }
        if cell.colspan != 1 {
            continue;
        }
        let insets = cell_inline_insets(cell, collapsed, vertical);
        let (mut cmin, mut cmax) = measure_node_intrinsic(builder, cell.node, vertical, control)?;
        cmin += insets;
        cmax += insets;
        let decl = if vertical {
            cell.st.height
        } else {
            cell.st.width
        };
        if let CssLength::Px(px) = decl {
            let v = px.max(0.0) + insets;
            cmax = cmax.max(v);
        }
        col_min[cell.col] = col_min[cell.col].max(cmin);
        col_max[cell.col] = col_max[cell.col].max(cmax);
    }

    // Pass 2: multi-column spanning cells (sorted by increasing colspan).
    let mut spans: Vec<usize> = (0..grid.cells.len())
        .filter(|&i| grid.cells[i].colspan > 1)
        .collect();
    spans.sort_by_key(|&i| grid.cells[i].colspan);
    for ci in spans {
        check_cancelled(control)?;
        let cell = &grid.cells[ci];
        let insets = cell_inline_insets(cell, collapsed, vertical);
        let (mut cmin, mut cmax) = measure_node_intrinsic(builder, cell.node, vertical, control)?;
        cmin += insets;
        cmax += insets;
        let decl = if vertical {
            cell.st.height
        } else {
            cell.st.width
        };
        if let CssLength::Px(px) = decl {
            let v = px.max(0.0) + insets;
            cmax = cmax.max(v);
        }
        let span_gap = col_spacing * (cell.colspan - 1) as f32;
        let range = cell.col..(cell.col + cell.colspan).min(ncols);
        let cur_min: f32 = range.clone().map(|k| col_min[k]).sum::<f32>() + span_gap;
        if cmin > cur_min {
            let add = (cmin - cur_min) / range.len().max(1) as f32;
            for k in range.clone() {
                col_min[k] += add;
            }
        }
        let cur_max: f32 = range.clone().map(|k| col_max[k]).sum::<f32>() + span_gap;
        if cmax > cur_max {
            let add = (cmax - cur_max) / range.len().max(1) as f32;
            for k in range.clone() {
                col_max[k] += add;
            }
        }
    }

    for c in 0..ncols {
        col_max[c] = col_max[c].max(col_min[c]);
    }
    Ok((col_min, col_max, extras))
}

/// Enforce the 1.0 px per-column floor while keeping the total sum equal to `target`.
fn enforce_floor_and_fit(widths: &mut [f32], target: f32) {
    let n = widths.len();
    if n == 0 || target <= 0.0 {
        return;
    }
    let floor = 1.0f32.min(target / n as f32);
    // Iteratively clamp small columns to `floor` and rescale remaining columns so sum == target.
    let mut locked = vec![false; n];
    loop {
        let mut locked_sum = 0.0f32;
        let mut free_sum = 0.0f32;
        for i in 0..n {
            if locked[i] {
                locked_sum += widths[i];
            } else {
                free_sum += widths[i];
            }
        }
        let remain = (target - locked_sum).max(0.0);
        if free_sum <= 0.0 {
            let free_count = locked.iter().filter(|&&l| !l).count();
            if free_count > 0 {
                let share = remain / free_count as f32;
                for i in 0..n {
                    if !locked[i] {
                        widths[i] = share;
                    }
                }
            }
            break;
        }
        let mut newly_locked = false;
        for i in 0..n {
            if !locked[i] {
                let scaled = widths[i] * (remain / free_sum);
                if scaled < floor {
                    widths[i] = floor;
                    locked[i] = true;
                    newly_locked = true;
                }
            }
        }
        if !newly_locked {
            for i in 0..n {
                if !locked[i] {
                    widths[i] *= remain / free_sum;
                }
            }
            break;
        }
    }
}

/// Compute `(table_outer_inline, col_widths)` for a table.
pub(super) fn compute_column_widths(
    builder: &FlowBuilder<'_>,
    grid: &TableGrid,
    table_st: &ComputedStyle,
    avail_inline: f32,
    collapsed: Option<&CollapsedGrid>,
    vertical: bool,
    control: Option<&Control<'_>>,
) -> Result<(f32, Vec<f32>)> {
    let ncols = grid.ncols;
    let (col_spacing, extras) = table_inline_extras(grid, table_st, collapsed, vertical);
    let table_decl = if vertical {
        table_st.height
    } else {
        table_st.width
    };
    let frame = table_frame(table_st, vertical);
    let explicit_table_outer = match table_decl {
        CssLength::Px(v) => Some((v + frame).min(avail_inline).max(0.0)),
        CssLength::Percent(p) => Some(
            (avail_inline * p / 100.0 + frame)
                .min(avail_inline)
                .max(0.0),
        ),
        CssLength::Auto => None,
    };

    // Collect explicit column widths from `<col>` / `<colgroup>` and row 0 cells.
    let mut specified: Vec<Option<f32>> = vec![None; ncols];
    let mut has_any_declared = false;
    let ref_for_pct = (explicit_table_outer.unwrap_or(avail_inline) - extras).max(0.0);

    // 1. `<col>` / `<colgroup>` widths.
    for (c, spec) in grid.cols.iter().enumerate().take(ncols) {
        let len = if vertical { spec.height } else { spec.width };
        match len {
            CssLength::Px(v) => {
                specified[c] = Some(v.max(0.0));
                has_any_declared = true;
            }
            CssLength::Percent(p) => {
                specified[c] = Some((ref_for_pct * p / 100.0).max(0.0));
                has_any_declared = true;
            }
            CssLength::Auto => {}
        }
    }

    // 2. First-row cell widths (both single-col and colspan).
    if !grid.rows.is_empty() {
        for cell in &grid.cells {
            if cell.row != 0 {
                continue;
            }
            let len = if vertical {
                cell.st.height
            } else {
                cell.st.width
            };
            let insets = cell_inline_insets(cell, collapsed, vertical);
            let declared_border_box = match len {
                CssLength::Px(v) => Some(v.max(0.0) + insets),
                CssLength::Percent(p) => Some((ref_for_pct * p / 100.0).max(0.0) + insets),
                CssLength::Auto => None,
            };
            let Some(total_w) = declared_border_box else {
                continue;
            };
            has_any_declared = true;
            if cell.colspan == 1 {
                if specified[cell.col].is_none() {
                    specified[cell.col] = Some(total_w);
                }
            } else {
                let range = cell.col..(cell.col + cell.colspan).min(ncols);
                let span_gap = col_spacing * (range.len().saturating_sub(1)) as f32;
                let known: f32 = range.clone().filter_map(|k| specified[k]).sum();
                let unspec: Vec<usize> = range.filter(|&k| specified[k].is_none()).collect();
                if !unspec.is_empty() {
                    let share = ((total_w - span_gap - known).max(0.0)) / unspec.len() as f32;
                    for k in unspec {
                        specified[k] = Some(share);
                    }
                }
            }
        }
    }

    // Fixed table layout (or explicit table width with explicit column/cell widths):
    // resolve directly from `<col>` + first-row declarations without scanning later rows.
    let use_fixed_distribution = (table_st.table_layout == TableLayout::Fixed
        && explicit_table_outer.is_some())
        || (explicit_table_outer.is_some() && has_any_declared);

    if use_fixed_distribution {
        let outer = explicit_table_outer.unwrap();
        let usable = (outer - extras).max(ncols as f32);
        let mut widths = vec![0.0f32; ncols];
        let mut spec_sum = 0.0f32;
        let mut auto_cols = Vec::new();
        for c in 0..ncols {
            if let Some(w) = specified[c] {
                widths[c] = w.max(1e-4);
                spec_sum += widths[c];
            } else {
                auto_cols.push(c);
            }
        }
        if auto_cols.is_empty() {
            // All columns declared: scale proportionally to fit `usable` with 1px floor.
            enforce_floor_and_fit(&mut widths, usable);
        } else if spec_sum + auto_cols.len() as f32 <= usable {
            // Remaining space goes equally to auto columns.
            let share = (usable - spec_sum) / auto_cols.len() as f32;
            for c in auto_cols {
                widths[c] = share;
            }
            enforce_floor_and_fit(&mut widths, usable);
        } else {
            // Overconstrained declared widths plus auto columns: give auto columns minimum floor
            // and scale declared columns into the remaining space.
            let floor = 1.0f32.min(usable / ncols as f32);
            for c in auto_cols {
                widths[c] = floor;
            }
            enforce_floor_and_fit(&mut widths, usable);
        }
        return Ok((outer, widths));
    }

    // Automatic table layout (CSS 2.1 §17.5.2.2): measure intrinsic min/max across all rows.
    let (col_min, col_max, _) =
        compute_intrinsic_column_bounds(builder, grid, table_st, collapsed, vertical, control)?;
    let sum_min: f32 = col_min.iter().sum();
    let sum_max: f32 = col_max.iter().sum();

    let (outer, usable) = if let Some(target_outer) = explicit_table_outer {
        (target_outer, (target_outer - extras).max(ncols as f32))
    } else {
        // Shrink-to-fit within avail_inline.
        let natural = (sum_max + extras).min(avail_inline).max(extras);
        (natural, (natural - extras).max(0.0))
    };

    let mut widths = vec![0.0f32; ncols];
    if usable <= 0.0 {
        return Ok((outer, widths));
    }
    if sum_max <= 0.0 {
        let share = usable / ncols as f32;
        widths.fill(share);
    } else if usable <= sum_min + 1e-4 {
        widths.copy_from_slice(&col_min);
        enforce_floor_and_fit(&mut widths, usable);
    } else if usable <= sum_max + 1e-4 {
        let delta_total = sum_max - sum_min;
        let extra = usable - sum_min;
        for c in 0..ncols {
            let grow = if delta_total > 1e-4 {
                extra * ((col_max[c] - col_min[c]) / delta_total)
            } else {
                0.0
            };
            widths[c] = col_min[c] + grow;
        }
    } else {
        // Extra width beyond sum_max: distribute proportionally to max content width.
        let ratio = usable / sum_max;
        for c in 0..ncols {
            widths[c] = col_max[c] * ratio;
        }
    }
    if explicit_table_outer.is_some() {
        enforce_floor_and_fit(&mut widths, usable);
    }
    Ok((outer, widths))
}
