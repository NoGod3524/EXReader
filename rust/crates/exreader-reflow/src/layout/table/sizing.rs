// SPDX-License-Identifier: MIT

//! CSS 2.1 table column sizing: fixed table layout, automatic intrinsic
//! min/max content measurement with real glyph shaping, column/colgroup specs,
//! colspan distribution, overconstrained scaling, and 1 px column floors.

use exreader_core::document::NodeKind;
use exreader_core::error::{Control, Error, Result, Stage, check_cancelled};

use crate::css::{
    BorderCollapse, BorderSide, ComputedStyle, CssDisplay, CssLength, FloatSide, TableLayout, share,
};
use crate::layout::floats::logical_sides;
use crate::layout::orthogonal::UnitStyle;
use crate::layout::{
    BlockKind, FlowBuilder, InlineAtom, PlacedGlyphItem, RunPurpose, border_width, cjk, line_shape,
    ruby,
};
use crate::text::{
    BOUNDARY_LINE, BidiAnalysis, GLYPH_COMBINED, GLYPH_HIDDEN, WritingMode, text_analyze,
};

use super::TableGrid;
use super::borders::CollapsedGrid;

/// Narrowest and preferred extents of the root block of a local context, with
/// its padding and frame but without margins. `basis` resolves its padding
/// percentages, and `borders` replaces its frame in a collapsed table.
pub(in crate::layout) fn measure_root(
    builder: &FlowBuilder<'_>,
    node: usize,
    width: f32,
    basis: f32,
    borders: Option<[f32; 4]>,
    control: Option<&Control<'_>>,
) -> Result<(f32, f32)> {
    let mut st = builder.source.style(node).clone();
    let sides = logical_sides(builder.writing_mode);
    for (i, side) in sides.into_iter().enumerate() {
        st.margin[side] = 0.;
        st.margin_pct[side] = 0.;
        if let Some(p) = st.padding_pct[side].take() {
            st.padding[side] = share(p, basis);
        }
        if let Some(borders) = borders {
            st.padding[side] = st.padding[side].max(0.) + borders[i];
            st.borders[side] = BorderSide::default();
        }
    }
    (st.width, st.height) = (CssLength::Auto, CssLength::Auto);
    (st.max_width, st.max_height) = (CssLength::Auto, CssLength::Auto);
    if builder.local_mode(node, &st) {
        let unit = UnitStyle {
            style: &st,
            shared: borders.is_some(),
        };
        let extent = builder.measure_local(node, width, Some(unit), control)?;
        return Ok((extent, extent));
    }
    let extent = measure_block(builder, node, &st, width, [0.; 2], control)?;
    Ok((extent.0 as f32, extent.1 as f32))
}

/// Extents of a margin box in a containing block of `width`, measured from
/// the root with `[x, end]` around the containing block. A block with a
/// definite size contributes it to both. Its maximum resolves against the
/// available width once a fixed size ends intrinsic measurement.
fn measure_block(
    builder: &FlowBuilder<'_>,
    node: usize,
    st: &ComputedStyle,
    width: f32,
    [x, end_inset]: [f32; 2],
    control: Option<&Control<'_>>,
) -> Result<(f64, f64)> {
    check_cancelled(control)?;
    builder.source.prepare_node(node, control)?;
    if st.display == CssDisplay::None || builder.source.start(node).is_none() {
        return Ok((0., 0.));
    }
    if builder.local_mode(node, st) {
        let extent = f64::from(x + builder.measure_local(node, width, None, control)? + end_inset);
        return Ok((extent, extent));
    }
    let vertical = builder.writing_mode.is_vertical();
    let sides = logical_sides(builder.writing_mode);
    let [_, end, _, start] = sides;
    let collapsed =
        st.display == CssDisplay::Table && st.border_collapse == BorderCollapse::Collapse;
    let [[left, before], [right, after]] = [start, end].map(|i| {
        let margin = if st.margin_auto[i] {
            0.
        } else if st.margin_pct[i] != 0. {
            share(st.margin_pct[i], width)
        } else {
            st.margin[i]
        };
        let padding = st.padding_pct[i].map_or(st.padding[i], |p| share(p, width));
        let frame = if collapsed {
            0.
        } else {
            padding.max(0.) + border_width(st.borders[i])
        };
        [margin.max(0.), frame]
    });
    let mut content = width - left - right - before - after;
    let (declared, limit) = builder.inline_lengths(st);
    let image = builder.source.kind(node) == NodeKind::Image;
    if !image {
        // A definite size ends intrinsic sizing, but its maximum still applies.
        content = match limit {
            CssLength::Px(px) => content.min(px.max(0.)),
            CssLength::Percent(p) if matches!(declared, CssLength::Px(_)) => {
                content.min(share(p, width).max(0.))
            }
            _ => content,
        };
        if let CssLength::Px(px) = declared {
            let content = builder.content_measure(content.min(px.max(0.)))?;
            builder.measure_definite(node, width, st, control)?;
            let extent = x + left + before + after + right + content + end_inset;
            return Ok((f64::from(extent), f64::from(extent)));
        }
    }
    let content = builder.content_measure(content)?;
    // A block narrowed by its limit is still placed by automatic margins.
    let mut outer = x + left;
    if st.margin_auto[start] {
        let room = (width - (content + before + after) - right).max(0.);
        outer += room / if st.margin_auto[end] { 2. } else { 1. };
    }
    let insets = f64::from(x + left + before + after + right + end_inset);
    let around = [outer + before, end_inset + (after + right)];
    if image {
        let size = builder.image_extent(node, st, content);
        let extent = f64::from(around[0] + size + around[1]);
        return Ok((extent.max(insets), extent.max(insets)));
    }
    if st.display == CssDisplay::Table {
        let grid = TableGrid::extract(builder, node, control)?;
        if grid.ncols == 0 || grid.rows.is_empty() {
            return Ok((insets, insets));
        }
        let rl = builder.writing_mode == WritingMode::VerticalRl;
        let borders = collapsed.then(|| CollapsedGrid::resolve(&grid, builder, st, vertical, rl));
        let spacing = if collapsed {
            0.
        } else if vertical {
            st.border_spacing_v.max(0.)
        } else {
            st.border_spacing.max(0.)
        };
        let outer = borders
            .as_ref()
            .map_or(0., |b| b.outer_col_start_half + b.outer_col_end_half);
        let columns = measure_columns(
            builder,
            &grid,
            st,
            content - outer,
            spacing,
            borders.as_ref(),
            true,
            control,
        )?;
        let [first, last] = borders
            .as_ref()
            .map_or([0.; 2], |b| [b.outer_col_start_half, b.outer_col_end_half]);
        let gaps = f64::from(spacing * (grid.ncols + 1) as f32);
        let extent = |widths: &[f32]| {
            let total: f64 = widths.iter().copied().map(f64::from).sum();
            f64::from(around[0] + first) + total + gaps + f64::from(last) + f64::from(around[1])
        };
        return Ok((extent(&columns.widths), extent(&columns.preferred)));
    }
    let (min, max) = measure_children(builder, node, st, content, around, control)?;
    Ok((min.max(insets), max.max(insets)))
}

fn measure_children(
    builder: &FlowBuilder<'_>,
    node: usize,
    st: &ComputedStyle,
    width: f32,
    around: [f32; 2],
    control: Option<&Control<'_>>,
) -> Result<(f64, f64)> {
    let mut atoms = Vec::new();
    let (mut min, mut max) = (0_f64, 0_f64);
    let flush = |atoms: &mut Vec<InlineAtom>,
                 min: &mut f64,
                 max: &mut f64,
                 after_float: Option<usize>|
     -> Result<()> {
        if !atoms.is_empty() {
            let (low, high) = measure_paragraph_intrinsic(
                builder,
                node,
                atoms,
                st,
                around,
                after_float,
                control,
            )?;
            atoms.clear();
            (*min, *max) = (min.max(low), max.max(high));
        }
        Ok(())
    };
    if !builder.node_has_block_children(node) {
        builder.collect_inline_atoms(node, &mut atoms, control)?;
        flush(&mut atoms, &mut min, &mut max, None)?;
        return Ok((min, max));
    }
    let mut child = builder.source.first_child(node);
    while let Some(at) = child {
        if builder.contains_flow_blocks(at) {
            child = builder.source.first_child(at);
            continue;
        }
        let style = builder.source.style(at);
        let following = builder.next_in_flow(node, at);
        if builder.is_flow_block(at, style) {
            // A float has its own intrinsic width, while the text preceding
            // it still sees past the float for bidi and first-line indent.
            let after_float = (style.float_side != FloatSide::None)
                .then_some(following)
                .flatten();
            flush(&mut atoms, &mut min, &mut max, after_float)?;
            let (low, high) = measure_block(builder, at, style, width, around, control)?;
            (min, max) = (min.max(low), max.max(high));
        } else if style.display != CssDisplay::None {
            builder.collect_inline_atoms(at, &mut atoms, control)?;
        }
        child = following;
    }
    flush(&mut atoms, &mut min, &mut max, None)?;
    Ok((min, max))
}

fn measure_paragraph_intrinsic(
    builder: &FlowBuilder<'_>,
    owner: usize,
    atoms: &[InlineAtom],
    block_st: &ComputedStyle,
    around: [f32; 2],
    after_float: Option<usize>,
    control: Option<&Control<'_>>,
) -> Result<(f64, f64)> {
    let vertical = builder.writing_mode.is_vertical();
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
            InlineAtom::Image { .. } | InlineAtom::Ruby { .. } => para_text.push('\u{fffc}'),
            InlineAtom::Break { .. } => para_text.push('\n'),
        }
        atom_ranges.push((p0, para_text.len(), atom));
    }
    if para_text.is_empty() {
        return Ok((0.0, 0.0));
    }
    let boundaries = text_analyze(&para_text)?;
    // During intrinsic measurement a float ends the current run, so the
    // following text starts a fresh bidi paragraph without preceding text.
    // Text before a float still sees ahead beyond it, matching native
    // exr_inline_prepare which skips floats while scanning forward.
    let bidi = if after_float.is_some() {
        let [_, after] = builder.text_around(owner, atoms);
        if after.is_empty() {
            BidiAnalysis::analyze(&para_text, block_st.direction)?
        } else {
            let text = [para_text.as_str(), after.as_str()].concat();
            BidiAnalysis::analyze(&text, block_st.direction)?.within(0..para_text.len())
        }
    } else {
        BidiAnalysis::analyze(&para_text, block_st.direction)?
    };
    let mut items = Vec::with_capacity(para_text.chars().count());
    let mut scalar_idx = 0usize;
    let mut ruby = ruby::Groups::default();
    let mut ranges = atom_ranges.into_iter().peekable();
    while let Some((p_start, _, atom)) = ranges.next() {
        match atom {
            InlineAtom::Ruby { .. } => {
                builder.push_ruby(&mut ruby, &mut items, atom, boundaries[p_start], 0, control)?;
                scalar_idx += 1;
            }
            InlineAtom::Break { node, offset } => {
                items.push(crate::layout::PlacedGlyphItem {
                    provider_break: None,
                    rtl: false,
                    changed_spelling: false,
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
                    style_lang: String::new(),
                    style_hyphens: crate::css::HyphensMode::None,
                    image_box: None,
                });
                scalar_idx += 1;
            }
            InlineAtom::Image {
                node,
                style,
                width,
                height,
                ..
            } => {
                let adv = if vertical { *height } else { *width };
                items.push(crate::layout::PlacedGlyphItem {
                    provider_break: None,
                    rtl: false,
                    changed_spelling: false,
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
                    style_lang: String::new(),
                    style_hyphens: crate::css::HyphensMode::None,
                    image_box: None,
                });
                scalar_idx += 1;
            }
            InlineAtom::Combined { text, style, .. } => {
                let em = style.font_size;
                // It breaks like its first character.
                let boundary = boundaries[p_start];
                items.push(crate::layout::PlacedGlyphItem {
                    provider_break: None,
                    rtl: false,
                    changed_spelling: false,
                    glyph: crate::text::Glyph {
                        start: 0,
                        end: 0,
                        codepoint: text.chars().next().map_or(0, u32::from),
                        glyph: 0,
                        x: 0.0,
                        baseline: 0.0,
                        advance: em,
                        size: em,
                        page: 0,
                        node: 0,
                        color: 0,
                        flags: GLYPH_COMBINED,
                        clip_left: 0.0,
                        clip_right: 0.0,
                        line_height: 0.0,
                        cluster_start: 0,
                        cluster_end: 0,
                        boundaries: u32::from(boundary),
                        font_index: 0,
                        offset_x: 0.0,
                        offset_y: 0.0,
                        bidi_level: 0,
                    },
                    break_ok: boundary & BOUNDARY_LINE != 0,
                    mandatory_break: false,
                    is_space: false,
                    style_lang: String::new(),
                    style_hyphens: crate::css::HyphensMode::None,
                    image_box: None,
                });
                scalar_idx += text.chars().count();
            }
            InlineAtom::Text(run) => {
                let (run, owners, gaps) = crate::layout::join_runs(run, &mut ranges);
                let run_scalars = run.text.chars().count();
                let item_start = items.len();
                builder.shape_inline_run(
                    &run,
                    p_start,
                    &para_text,
                    &boundaries,
                    &bidi,
                    scalar_idx,
                    vertical,
                    RunPurpose::Measure,
                    &owners,
                    &mut items,
                    control,
                )?;
                crate::layout::skip_gaps(&mut items[item_start..], &gaps);
                scalar_idx += run_scalars;
            }
        }
    }

    // Compute min_content (widest unbreakable segment) and max_content (widest line between
    // mandatory breaks, stripping leading/trailing collapsible spaces).
    // Account for the first line exactly once in both measurements. An
    // inline prefix measured to place a float is not a new paragraph.
    let title = builder.title_root(owner).is_some();
    let breaks = if title {
        Vec::new()
    } else {
        builder.raw_breaks(atoms)
    };
    // Every raw line is measured on its own.
    for part in breaks.iter().rev() {
        let at = items.partition_point(|it| it.glyph.start < part.start);
        if at > 0 && at < items.len() {
            let mut end = items[at - 1].clone();
            end.glyph.flags |= GLYPH_HIDDEN;
            end.glyph.advance = 0.;
            end.mandatory_break = true;
            items.insert(at, end);
        }
    }
    let declared = if title {
        0.
    } else {
        let beyond = !block_st.text_indent_declared
            && after_float.is_some()
            && builder.han_behind(owner, after_float);
        let han = !block_st.text_indent_declared && cjk::opens_paragraph(atoms, [false, beyond]);
        builder.styled_indent(owner, block_st, han).max(0.)
    };
    let prose = !title && !block_st.text_indent_declared && builder.prose_gap(owner).is_some();
    builder.protect_spaces(&mut items, "");
    for it in &mut items {
        // A soft hyphen stays invisible unless the line breaks behind it.
        if it.glyph.codepoint == 0xad {
            it.glyph.advance = 0.;
        }
    }
    let font = builder.font.as_deref();
    // Indent of the line at `start` if it opens the paragraph or a raw line.
    let indent_at = |items: &[PlacedGlyphItem], start: usize| -> f32 {
        let at = items[start].glyph.start;
        let next = breaks.partition_point(|part| part.start <= at);
        let Some(part) = next.checked_sub(1).map(|i| &breaks[i]) else {
            if prose && start > 0 && items[start - 1].markup_break() {
                let (_, han) = cjk::paragraph(items, start, 0, [false; 2]);
                return builder.styled_indent(owner, block_st, han).max(0.);
            }
            // Collapsible spaces in front of the first word do not use up its indent.
            let first = items[..start]
                .iter()
                .all(|it| it.is_space || it.markup_break());
            return if first { declared } else { 0. };
        };
        let opens = start == 0 || !part.resumes && items[start - 1].glyph.start < part.start;
        if !opens || part.kind != BlockKind::Body {
            return 0.;
        }
        if !part.indented {
            let (_, han) = cjk::paragraph(items, start, builder.raw_context(part), [false; 2]);
            return builder.styled_indent(owner, block_st, han).max(0.);
        }
        let own = block_st.text_indent_declared && part.leads;
        (2. * block_st.font_size + if own { block_st.text_indent } else { 0. }).max(0.)
    };
    let width = |items: &[PlacedGlyphItem]| -> f32 {
        // Closing marks in front of a trailing space do not end the line.
        let compressed = cjk::segment(items, font);
        let line = compressed.as_deref().unwrap_or(items);
        let used = line.iter().rposition(|it| !it.is_space);
        let line = &line[..used.map_or(0, |last| last + 1)];
        (line.iter().enumerate())
            .map(|(i, it)| it.glyph.advance + line_shape::kerning(font, line, i))
            .sum()
    };
    let [x, inset] = around;
    let (mut min, mut max) = (0_f64, 0_f64);
    let mut opening = 0;
    for line in items.split(|it| it.mandatory_break) {
        let start = opening;
        opening += line.len() + 1;
        if !line.is_empty() {
            let indent = indent_at(&items, start);
            max = max.max(
                f64::from(x)
                    + (f64::from(indent) + cjk::unwrapped_width(line, font))
                    + f64::from(inset),
            );
        }
    }
    let mut items = std::sync::Arc::new(items);
    let mut start = 0;
    while start < items.len() {
        if items[start].mandatory_break {
            start += 1;
            continue;
        }
        let ends = |end: &usize| {
            let next = &items[*end];
            next.mandatory_break || (next.break_ok && !next.is_space)
        };
        let mut end = (start + 1..items.len()).find(ends).unwrap_or(items.len());
        let mut indent = indent_at(&items, start);
        loop {
            let count = items.len();
            let split = builder.narrowest_break(&mut items, start..end, block_st, control)?;
            let stop = split.unwrap_or(end);
            let indent = std::mem::take(&mut indent);
            let next = items.get(stop).filter(|_| split.is_none());
            let wrapped = next.is_some_and(|it| !it.mandatory_break);
            let line = builder.finish_line(&items, start, stop, wrapped, control)?;
            let line = line.as_deref().unwrap_or(&items[start..stop]);
            min = min.max(f64::from(x + width(line) + indent + inset));
            start = stop;
            if split.is_none() {
                break;
            }
            end = end + items.len() - count;
        }
    }
    Ok((min, max))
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

/// Column widths before fitting, with the strength of their declarations.
struct Columns {
    widths: Vec<f32>,
    preferred: Vec<f32>,
    /// 0 for automatic, 1 for a share of a span and 2 for a declared column.
    kinds: Vec<u8>,
    fixed: bool,
}

/// Share the part of `desired` which the columns of a span do not cover.
fn widen(widths: &mut [f32], kinds: &mut [u8], desired: f32) {
    let total: f32 = widths.iter().sum();
    let free = kinds.iter().filter(|&&k| k < 2).count();
    if desired <= total {
        return;
    }
    let share = (desired - total) / if free > 0 { free } else { widths.len() } as f32;
    for (width, kind) in widths.iter_mut().zip(kinds) {
        if free == 0 || *kind < 2 {
            *width += share;
            *kind = (*kind).max(1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_columns(
    builder: &FlowBuilder<'_>,
    grid: &TableGrid,
    st: &ComputedStyle,
    width: f32,
    spacing: f32,
    collapsed: Option<&CollapsedGrid>,
    intrinsic: bool,
    control: Option<&Control<'_>>,
) -> Result<Columns> {
    let vertical = builder.writing_mode.is_vertical();
    let sides = logical_sides(builder.writing_mode);
    let count = grid.ncols;
    let declared = if vertical { st.height } else { st.width };
    let fixed = st.table_layout == TableLayout::Fixed
        && match declared {
            CssLength::Px(_) => true,
            CssLength::Percent(_) => !intrinsic,
            CssLength::Auto => false,
        };
    if width - spacing * ((count + 1) as f32) < count as f32 {
        return Err(Error::limit(
            "Table has less than one pixel per column after border spacing",
        ));
    }
    let used = |length: CssLength| match length {
        CssLength::Px(px) => Some(px.max(0.)),
        CssLength::Percent(p) => Some(share(p, width).max(0.)),
        CssLength::Auto => None,
    };
    let mut widths = vec![0.; count];
    for (slot, column) in widths.iter_mut().zip(&grid.cols) {
        let length = if vertical {
            column.height
        } else {
            column.width
        };
        *slot = used(length).unwrap_or(0.);
    }
    let mut kinds: Vec<u8> = widths.iter().map(|&w| if w > 0. { 2 } else { 0 }).collect();
    let mut preferred = widths.clone();
    let mut order: Vec<_> = grid.cells.iter().filter(|c| !fixed || c.row == 0).collect();
    order.sort_by_key(|c| c.colspan);
    let total = order.len().max(1) as u64;
    for (done, cell) in order.into_iter().enumerate() {
        if let Some(ctrl) = control {
            ctrl.poll(Stage::Layout, done as u64, total)?;
        }
        let borders = collapsed.map(|grid| {
            let (start, end, left, right) =
                grid.cell_insets(cell.row, cell.rowspan, cell.col, cell.colspan);
            [start, right, end, left]
        });
        let insets: f32 = [1, 3]
            .into_iter()
            .map(|i| {
                let side = sides[i];
                let padding =
                    cell.st.padding_pct[side].map_or(cell.st.padding[side], |p| share(p, width));
                padding.max(0.)
                    + borders.map_or_else(|| border_width(cell.st.borders[side]), |b| b[i])
            })
            .sum();
        let length = if vertical {
            cell.st.height
        } else {
            cell.st.width
        };
        let own = used(length).map_or(0., |v| (v + insets).min(width * 64.));
        let (mut min, mut max) = (0., 0.);
        if !fixed {
            (min, max) = measure_root(builder, cell.node, width, width, borders, control)?;
            // The cell cursor needs one content pixel besides its insets.
            min = min.max(insets + 1.);
        }
        min = min.max(own);
        max = max.max(min).max(own);
        let gaps = spacing * (cell.colspan - 1) as f32;
        min = (min - gaps).max(0.);
        max = (max - gaps).max(min);
        let range = cell.col..cell.col + cell.colspan;
        if cell.colspan == 1 {
            widths[cell.col] = widths[cell.col].max(min);
            preferred[cell.col] = preferred[cell.col].max(max);
            if own > 0. {
                kinds[cell.col] = 2;
            }
        } else {
            widen(&mut widths[range.clone()], &mut kinds[range.clone()], min);
            for (preferred, &width) in preferred.iter_mut().zip(&widths) {
                *preferred = preferred.max(width);
            }
            widen(&mut preferred[range.clone()], &mut kinds[range], max);
        }
    }
    for (width, preferred) in widths.iter_mut().zip(&mut preferred) {
        *width = width.max(1.);
        *preferred = preferred.max(*width);
    }
    Ok(Columns {
        widths,
        preferred,
        kinds,
        fixed,
    })
}

/// Scale the columns into `available`, keeping each at least one pixel wide.
fn fit_columns(widths: &mut [f32], mut available: f32) {
    let mut locked = vec![false; widths.len()];
    loop {
        let free = locked.iter().filter(|&&l| !l).count();
        let total: f32 = widths
            .iter()
            .zip(&locked)
            .filter(|(_, l)| !**l)
            .map(|(w, _)| w)
            .sum();
        let scaled = |width: f32| {
            if total > 0. {
                width * available / total
            } else {
                available / free as f32
            }
        };
        let narrow: Vec<usize> = (0..widths.len())
            .filter(|&i| !locked[i] && scaled(widths[i]) < 1.)
            .collect();
        if narrow.is_empty() {
            for (width, _) in widths.iter_mut().zip(&locked).filter(|(_, l)| !**l) {
                *width = scaled(*width);
            }
            return;
        }
        for i in narrow {
            locked[i] = true;
            widths[i] = 1.;
            available -= 1.;
        }
        if locked.iter().all(|&l| l) {
            return;
        }
    }
}

/// Leading edges of all columns and the width of the table without its outer
/// half borders. An automatic table shrinks, and the first value moves it
/// for its automatic margins.
pub(super) fn column_edges(
    builder: &FlowBuilder<'_>,
    grid: &TableGrid,
    st: &ComputedStyle,
    width: f32,
    spacing: f32,
    collapsed: Option<&CollapsedGrid>,
    control: Option<&Control<'_>>,
) -> Result<(f32, Vec<f32>)> {
    let Columns {
        mut widths,
        preferred,
        kinds,
        fixed,
    } = measure_columns(builder, grid, st, width, spacing, collapsed, false, control)?;
    let count = widths.len();
    let gaps = spacing * (count + 1) as f32;
    let (mut width, mut shift) = (width, 0.);
    let vertical = builder.writing_mode.is_vertical();
    let declared = if vertical { st.height } else { st.width };
    // Shares of the spare room are rounded once, from exact totals.
    let sum = |widths: &[f32]| widths.iter().copied().map(f64::from).sum::<f64>();
    let (min_total, max_total) = (sum(&widths), sum(&preferred));
    if !fixed && declared == CssLength::Auto {
        let shrink = f64::from(width).min(max_total + f64::from(gaps)) as f32;
        let [_, end, _, start] = logical_sides(builder.writing_mode);
        if st.margin_auto[start] {
            shift = (width - shrink) / if st.margin_auto[end] { 2. } else { 1. };
        }
        width = shrink;
    }
    let available = width - gaps;
    if !fixed && min_total < f64::from(available) && max_total > min_total {
        let fraction = ((f64::from(available) - min_total) / (max_total - min_total)).min(1.);
        for (width, preferred) in widths.iter_mut().zip(&preferred) {
            *width += (f64::from(preferred - *width) * fraction) as f32;
        }
    }
    let total: f32 = widths.iter().sum();
    let lowest = kinds.iter().copied().min().unwrap_or(2);
    if lowest < 2 && total < available {
        // Spare room belongs to the columns without a declared width.
        let weight = |i: usize| if fixed { 1. } else { f64::from(preferred[i]) };
        let automatic = (0..count).filter(|&i| kinds[i] == lowest);
        let weights: f64 = automatic.clone().map(weight).sum();
        for i in automatic {
            widths[i] += (f64::from(available - total) * (weight(i) / weights)) as f32;
        }
    }
    fit_columns(&mut widths, available);
    let mut edges = vec![spacing; count + 1];
    for i in 0..count {
        let rest = (count - i - 1) as f32 * (1. + spacing);
        edges[i + 1] = (width - rest)
            .min(edges[i] + widths[i] + spacing)
            .max(edges[i] + 1. + spacing);
    }
    edges[count] = width;
    for i in (2..=count).rev() {
        edges[i - 1] = edges[i - 1].min(edges[i] - 1. - spacing);
    }
    Ok((shift, edges))
}
