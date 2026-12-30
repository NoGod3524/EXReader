// SPDX-License-Identifier: MIT

//! Float margin boxes and available inline space in a formatting context.
use super::fragment::{Probe, Unit};
use super::table::sizing::measure_root;
use super::*;

const RETRIES: usize = 256;
pub(super) const MAX_FLOATS: usize = 128;

pub(super) fn oversized_content() -> Error {
    Error::limit("Floating content contains an item larger than a page")
}

fn count_floats(
    root: Option<super::fragment::Root>,
    pending: &[PendingFloat],
    table: Option<&super::table::TableContinuation>,
    beside: Option<&BesideTable>,
    local: Option<&super::orthogonal::Local>,
) -> usize {
    let nested = [
        beside.and_then(|table| table.cursor.as_ref()),
        local.map(|local| &local.checkpoint),
    ];
    usize::from(root.is_some_and(|root| root.floating))
        + pending
            .iter()
            .map(|float| &float.cursor)
            .chain(nested.into_iter().flatten())
            .map(|cursor| cursor.float_cursors())
            .sum::<usize>()
        + table.map_or(0, super::table::TableContinuation::float_cursors)
}

impl FlowCheckpoint {
    pub(super) fn float_cursors(&self) -> usize {
        count_floats(
            self.root,
            &self.pending_floats,
            self.table_resume.as_ref(),
            self.beside.as_ref(),
            self.local_resume.as_ref(),
        )
    }
}

/// Block start, inline end, block end and inline start in physical order.
pub(super) fn logical_sides(mode: WritingMode) -> [usize; 4] {
    match mode {
        WritingMode::HorizontalTb => [0, 1, 2, 3],
        WritingMode::VerticalRl => [1, 2, 3, 0],
        WritingMode::VerticalLr => [3, 2, 1, 0],
    }
}

fn clears(clear: ClearSide, side: FloatSide) -> bool {
    matches!(
        (clear, side),
        (ClearSide::Both, _)
            | (ClearSide::Left, FloatSide::Left)
            | (ClearSide::Right, FloatSide::Right)
    )
}

/// Logical margins and inline sizes of a box placed next to floats.
struct PlacedBox {
    margin: [f32; 4],
    auto_start: bool,
    auto_end: bool,
    /// Declared and maximum border box.
    declared: Option<f32>,
    limit: Option<f32>,
}

impl FlowBuilder<'_> {
    pub(super) fn space_at(
        &self,
        y: f32,
        height: f32,
        x: f32,
        width: f32,
    ) -> (f32, f32, Option<f32>) {
        let (mut left, mut right) = (x, x + width);
        let mut next: Option<f32> = None;
        for f in &self.floats {
            if f.end_pos <= y + 0.001
                || f.start_pos >= y + height - 0.001
                || f.x + f.width <= x
                || f.x >= x + width
            {
                continue;
            }
            match f.side {
                FloatSide::Left => left = left.max(f.x + f.width),
                FloatSide::Right => right = right.min(f.x),
                FloatSide::None => continue,
            }
            next = Some(next.map_or(f.end_pos, |prev| prev.min(f.end_pos)));
        }
        (left, (right - left).max(0.0), next)
    }

    pub(super) fn corridor(&mut self, x: f32, width: f32, height: f32, minimum: f32) -> (f32, f32) {
        loop {
            self.prune_floats();
            let (left, space, next) = self.space_at(self.cursor_block, height, x, width);
            if space + 0.001 >= minimum.min(width) || next.is_none() {
                return (left, space.max(1.0));
            }
            self.cursor_block = next.unwrap_or(self.cursor_block);
        }
    }

    fn placed_box(&self, st: &ComputedStyle, basis: f32) -> PlacedBox {
        let sides = logical_sides(self.writing_mode);
        let used = |value: CssLength| match value {
            CssLength::Px(px) => Some(px.max(0.)),
            CssLength::Percent(p) => Some(share(p, basis).max(0.)),
            CssLength::Auto => None,
        };
        let collapsed = st.display == CssDisplay::Table
            && st.border_collapse == crate::css::BorderCollapse::Collapse;
        let frame = if collapsed {
            0.
        } else {
            [sides[1], sides[3]]
                .into_iter()
                .map(|i| {
                    let padding = st.padding_pct[i].map_or(st.padding[i], |p| share(p, basis));
                    padding.max(0.) + border_width(st.borders[i])
                })
                .sum()
        };
        let (inline, limit) = self.inline_lengths(st);
        PlacedBox {
            margin: sides.map(|i| {
                if st.margin_auto[i] {
                    0.
                } else if st.margin_pct[i] != 0. {
                    share(st.margin_pct[i], basis).max(0.)
                } else {
                    st.margin[i].max(0.)
                }
            }),
            auto_start: st.margin_auto[sides[3]],
            auto_end: st.margin_auto[sides[1]],
            declared: used(inline).map(|v| v + frame),
            limit: used(limit).map(|v| v + frame),
        }
    }

    /// Find a place for a floating margin box. `None` asks for a new page.
    fn float_slot(
        &mut self,
        outer: f32,
        height: f32,
        clear: ClearSide,
        x: f32,
        width: f32,
    ) -> Result<Option<(f32, f32)>> {
        self.prune_floats();
        let mut y = self.cursor_block;
        for f in &self.floats {
            // A later float cannot rise above an earlier float.
            y = y.max(f.start_pos);
            if clears(clear, f.side) {
                y = y.max(f.end_pos);
            }
        }
        loop {
            let (left, room, next) = self.space_at(y, height, x, width);
            match next {
                Some(end) if room + 0.001 < outer => y = end,
                _ => return Ok(self.page_fits(y, height)?.then_some((left, y))),
            }
        }
    }

    /// A float on the current line can force a break before it. If it
    /// has already moved below other floats, leave that line pending.
    fn passes_pending(&self, pending: f32, y: f32, beside: f32) -> bool {
        pending > 0. && y <= self.cursor_block && pending > beside + 0.001
    }

    fn add_float(
        &mut self,
        side: FloatSide,
        [x, y]: [f32; 2],
        [width, height]: [f32; 2],
    ) -> Result<()> {
        self.prune_floats();
        if self.floats.len() == MAX_FLOATS {
            return Err(Error::limit(
                "More than 128 live floats in one formatting context",
            ));
        }
        self.floats.push(FloatRect {
            side,
            start_pos: y,
            end_pos: y + height,
            x,
            width,
        });
        Ok(())
    }

    /// Place a floating image. Returns `false` if the page must advance first.
    fn float_image(
        &mut self,
        node: usize,
        x: f32,
        width: f32,
        pending: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<bool> {
        let sides = logical_sides(self.writing_mode);
        let place = self.placed_box(st, width);
        let [mt, mr, mb, ml] = place.margin;
        let inset = sides.map(|i| {
            let padding = st.padding_pct[i].map_or(st.padding[i], |p| share(p, width));
            padding.max(0.) + border_width(st.borders[i])
        });
        let unit = self.unit_image(node, st, width, place.margin, inset);
        let size = unit.size;
        let outer = unit.width + mr + ml;
        let height = (size.block + inset[0] + inset[2] + mt + mb).max(1.);
        let Some((_, y)) = self.float_slot(outer, height, st.clear_side, x, width)? else {
            self.advance_floats(control)?;
            return Ok(false);
        };
        let (mut left, space, _) = self.space_at(y, height, x, width);
        if self.passes_pending(pending, y, space - outer) {
            self.flush_batch(self.frames.len() - 2, true, control)?;
            return Ok(false);
        }
        if st.float_side == FloatSide::Right {
            left += (space - outer).max(0.);
        }
        self.open_page_for_float(node);
        let saved = self.cursor_block;
        if has_box_decoration(st) {
            self.cursor_block = y + height - mb;
            self.finalize_open_block(
                &OpenBlockBox {
                    node,
                    inline_start: left + ml,
                    inline_size: unit.width,
                    start_pos: y + mt,
                    parent_inset: self.bottom_inset,
                    box_insert_at: self.boxes.len(),
                    st: st.clone(),
                },
                true,
            );
        }
        self.cursor_block = y + mt + inset[0];
        self.push_image(node, left + ml + inset[3] + unit.shift, size);
        self.cursor_block = saved;
        self.note_inline(left + outer);
        self.add_float(st.float_side, [left, y], [outer, height])?;
        self.take_source_error()?;
        Ok(true)
    }

    /// Place a floating block. Returns `false` if the page must advance first.
    pub(super) fn layout_float(
        &mut self,
        node: usize,
        x: f32,
        width: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<bool> {
        if self.float_depth >= 8 {
            return Err(Error::limit("Cannot prepare BFC fragment cursor"));
        }
        let pending = self.settle_batch();
        if self.source.kind(node) == NodeKind::Image {
            return self.float_image(node, x, width, pending, st, control);
        }
        let place = self.placed_box(st, width);
        let [mt, mr, mb, ml] = place.margin;
        let available = width - ml - mr;
        if available < 1. {
            return Err(Error::limit("Float margins leave no inline extent"));
        }
        let mut extent = if let Some(declared) = place.declared {
            declared
        } else {
            let key = [available, width].map(f32::to_bits);
            let (minimum, preferred) = match self.float_widths {
                Some((last, offered, widths)) if last == node && offered == key => widths,
                _ => {
                    let widths = measure_root(self, node, available, width, None, control)?;
                    self.float_widths = Some((node, key, widths));
                    widths
                }
            };
            let minimum = minimum.min(place.limit.unwrap_or(minimum));
            let need = available.min(minimum) + ml + mr;
            let Some((_, y)) = self.float_slot(need, 1., st.clear_side, x, width)? else {
                self.advance_floats(control)?;
                return Ok(false);
            };
            let (_, space, _) = self.space_at(y, 1., x, width);
            preferred.min(available).min(space - ml - mr).max(minimum)
        };
        extent = extent.min(place.limit.unwrap_or(extent));
        let room = self.flow_room();
        let fixed = if self.allow_breaks && self.has_orthogonal_flow(node) {
            let fixed = room - mt - mb;
            if fixed < 1. {
                return Err(Error::limit(
                    "Floating margins leave no orthogonal viewport",
                ));
            }
            Some(fixed)
        } else {
            None
        };
        let unit = Unit {
            node,
            inline: extent.min(available).max(1.),
            basis: width,
            fixed,
            borders: None,
        };
        let Some(mut slice) = self.flow_fragment(unit, None, room, 0., Probe::Normal, control)?
        else {
            self.unfit_float = pending > 0.;
            return Err(oversized_content());
        };
        let Some(first) = &slice.fragment else {
            return Err(Error::format("Floating unit has no fragment"));
        };
        let long = self.allow_breaks && (!slice.finished || first.block + mt + mb > room + 0.01);
        let outer = unit.inline.max(first.inline) + mr + ml;
        let mut height = first.block + mt + mb;
        if outer > width + 0.01 || !height.is_finite() {
            return Err(Error::limit(
                "Floating content exceeds its containing inline extent",
            ));
        }
        let probe = if long { 1. } else { height };
        let Some((_, y)) = self.float_slot(outer, probe, st.clear_side, x, width)? else {
            self.advance_floats(control)?;
            return Ok(false);
        };
        if long {
            let budget = self.flow_bottom() - y - mt;
            // Reuse the initial probe when it already has this exact extent.
            if (budget - room).abs() > 0.001 || slice.finished {
                let slice_at =
                    self.flow_fragment_at(y + mt, unit, None, budget, mb, Probe::Normal, control)?;
                let Some(next) = slice_at else {
                    if y > self.margin + 0.001 {
                        self.advance_floats(control)?;
                        return Ok(false);
                    }
                    return Err(Error::limit(
                        "Floating margins or unbreakable content exceed page height",
                    ));
                };
                slice = next;
            }
            let block = slice.fragment.as_ref().map_or(0., |f| f.block);
            height = mt + block + if slice.finished { mb } else { 0. };
        }
        let Some(fragment) = slice.fragment.take() else {
            return Err(Error::format("Floating fragment made no progress"));
        };
        let (mut left, space, _) = self.space_at(y, height, x, width);
        if self.passes_pending(pending, y, space - outer) {
            self.flush_batch(self.frames.len() - 2, true, control)?;
            return Ok(false);
        }
        if st.float_side == FloatSide::Right {
            left += (space - outer).max(0.);
        }
        self.open_page_at(node);
        self.paste(fragment, node, [left + ml, y + mt], 0., false);
        if height > 0. {
            self.add_float(st.float_side, [left, y], [outer, height])?;
        }
        // The surrounding flow continues behind the whole float.
        let end = self.source.end(node).unwrap_or_default();
        self.last_offset = self.last_offset.max(end);
        if !slice.finished {
            if self.pending_floats.len() == MAX_FLOATS {
                self.check_float_cursors()?;
            }
            self.pending_floats.push(PendingFloat {
                side: st.float_side,
                unit,
                outer,
                margins: [ml, mb],
                x,
                width,
                inset: self.bottom_inset,
                cursor: slice.cursor,
            });
        }
        self.take_source_error()?;
        Ok(true)
    }
}

// A floating block has its own page cursor. Keeping only the unfinished
// flow lets a pager seek or roll back without retaining the previous pages.
#[derive(Clone)]
pub(super) struct PendingFloat {
    side: FloatSide,
    unit: Unit,
    outer: f32,
    /// Inline start and block end margins. The block start is consumed.
    margins: [f32; 2],
    x: f32,
    width: f32,
    /// Padding below the blocks which contained the float.
    inset: f32,
    pub(super) cursor: Arc<FlowCheckpoint>,
}

impl PendingFloat {
    pub(super) fn bytes(&self) -> usize {
        FlowBuilder::checkpoint_memory(&self.cursor)
    }
}

/// A table next to a float, which keeps its columns on every page.
#[derive(Clone)]
pub(super) struct BesideTable {
    unit: Unit,
    x: f32,
    width: f32,
    /// Narrowest and preferred border box.
    bounds: [f32; 2],
    pub(super) cursor: Option<Arc<FlowCheckpoint>>,
}

impl BesideTable {
    pub(super) fn bytes(&self) -> usize {
        self.cursor
            .as_deref()
            .map_or(0, FlowBuilder::checkpoint_memory)
    }
}

impl FlowBuilder<'_> {
    /// Unfinished floats of this flow and of every context within it.
    fn float_cursors(&self) -> usize {
        count_floats(
            self.root,
            &self.pending_floats,
            self.table_resume.as_ref(),
            self.beside.as_ref(),
            self.local_resume.as_ref(),
        )
    }

    pub(super) fn check_float_cursors(&self) -> Result<()> {
        if self.float_cursors() > MAX_FLOATS {
            return Err(Error::limit(
                "More than 128 floating cursors in a pager tree",
            ));
        }
        Ok(())
    }

    pub(super) fn advance_floats(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        if !self.streaming
            && let Some(ctrl) = control
        {
            ctrl.poll(
                exreader_core::error::Stage::Layout,
                self.last_offset.min(self.source.text_len()) as u64,
                self.source.text_len() as u64,
            )?;
        }
        self.new_page();
        // The extent of a local context can still change before its next
        // page is requested. The caller suspends its own content as well.
        self.floats_due = true;
        if self.streaming {
            Ok(())
        } else {
            self.resume_due(control)
        }
    }

    /// Continue the floats of the previous page before any other content.
    pub(super) fn resume_due(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        if std::mem::take(&mut self.floats_due) {
            self.resume_floats(control)?;
        }
        Ok(())
    }

    /// A continued float opens the next page at the position already read
    /// by the shaper. It can be ahead of the first line that did not fit.
    /// The copied lines move the start back, but retain that end offset.
    pub(super) fn note_float_read(&mut self, tail: &[PlacedGlyphItem]) {
        if self.root.is_none_or(|root| !root.floating) {
            return;
        }
        let Some(first) = tail.first() else {
            return;
        };
        if first.glyph.end < self.last_offset {
            return;
        }
        // A new line opportunity flushes a shaping run as soon as its
        // first scalar arrives. Simple fonts flush at every grapheme.
        let mut read = first.glyph.cluster_end;
        for pair in tail.windows(2) {
            let next = &pair[1];
            let g = &next.glyph;
            if g.boundaries & u32::from(BOUNDARY_GRAPHEME) != 0
                && (next.break_ok
                    || next.mandatory_break
                    || !self
                        .font
                        .as_ref()
                        .is_some_and(|font| font.uses_layout_tables(pair[0].glyph.font_index)))
            {
                // The next glyph may already be a ligature. Only its
                // first scalar was needed to close the preceding run.
                let bytes = char::from_u32(g.codepoint).map_or(1, char::len_utf8);
                read = read.max(g.start.saturating_add(bytes).min(g.end));
                break;
            }
            read = read.max(g.cluster_end);
        }
        self.last_offset = self.last_offset.max(read);
    }

    /// Continue unfinished floats at the top of a new page.
    fn resume_floats(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        let mut index = 0;
        while index < self.pending_floats.len() {
            check_cancelled(control)?;
            let flow = self.pending_floats[index].clone();
            let inset = std::mem::replace(&mut self.bottom_inset, flow.inset);
            let bottom = self.flow_bottom();
            let slot = self.float_slot(flow.outer, 1., ClearSide::None, flow.x, flow.width);
            self.bottom_inset = inset;
            let Some((_, y)) = slot? else {
                break;
            };
            let [ml, mb] = flow.margins;
            let cursor = Some(&flow.cursor);
            let slice = self.flow_fragment_at(
                y,
                flow.unit,
                cursor,
                bottom - y,
                mb,
                Probe::Normal,
                control,
            )?;
            let Some(slice) = slice else {
                if y > self.margin + 0.001 {
                    break;
                }
                return Err(Error::limit(
                    "Float continuation cannot fit its first unbreakable item",
                ));
            };
            if let Some(fragment) = slice.fragment {
                let height = fragment.block + if slice.finished { mb } else { 0. };
                let (mut left, space, _) = self.space_at(y, height, flow.x, flow.width);
                if flow.side == FloatSide::Right {
                    left += (space - flow.outer).max(0.);
                }
                // The page starts where the previous one stopped reading,
                // which can be behind a line that did not fit.
                let read = flow.cursor.last_offset;
                let start = fragment.layout.pages.first().map_or(read, |p| p.start);
                self.open_page(if flow.cursor.resume.is_some() {
                    read.max(start)
                } else {
                    read
                });
                self.paste(fragment, flow.unit.node, [left + ml, y], 0., false);
                if height > 0. {
                    self.add_float(flow.side, [left, y], [flow.outer, height])?;
                }
            }
            if slice.finished {
                self.pending_floats.remove(index);
            } else {
                self.pending_floats[index].cursor = slice.cursor;
                index += 1;
            }
        }
        Ok(())
    }

    /// Whether an unfinished float on the cleared side needs another page.
    pub(super) fn wait_for_float(&self, clear: ClearSide) -> bool {
        self.pending_floats.iter().any(|f| clears(clear, f.side))
    }

    /// Open a table as an independent context next to the current floats.
    pub(super) fn beside_table(
        &self,
        node: usize,
        x: f32,
        width: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<BesideTable> {
        let place = self.placed_box(st, width);
        let [mt, mr, mb, ml] = place.margin;
        let available = width - ml - mr;
        if available < 1. {
            return Err(Error::limit("Table margins leave no inline extent"));
        }
        let (mut minimum, mut preferred) = if let Some(declared) = place.declared {
            (declared, declared)
        } else {
            measure_root(self, node, available, width, None, control)?
        };
        if let Some(limit) = place.limit {
            minimum = minimum.min(limit);
            preferred = preferred.min(limit);
        }
        let minimum = minimum.min(available).max(1.);
        let preferred = preferred.min(available).max(minimum);
        let fixed = if self.allow_breaks && self.has_orthogonal_flow(node) {
            let fixed = self.flow_room() - mt - mb;
            if fixed < 1. {
                return Err(Error::limit("Table margins leave no orthogonal viewport"));
            }
            Some(fixed)
        } else {
            None
        };
        Ok(BesideTable {
            unit: Unit {
                node,
                inline: minimum,
                basis: width,
                fixed,
                borders: None,
            },
            x,
            width,
            bounds: [minimum, preferred],
            cursor: None,
        })
    }

    /// Place the next fragment of a table in one rectangle clear of floats.
    /// Returns `false` if the table continues on another page.
    pub(super) fn step_beside(
        &mut self,
        mut table: BesideTable,
        control: Option<&Control<'_>>,
    ) -> Result<bool> {
        let node = table.unit.node;
        let st = self.source.style(node).clone();
        let place = self.placed_box(&st, table.width);
        let [mut mt, mr, mb, ml] = place.margin;
        let (x, width) = (table.x, table.width);
        let [minimum, widest] = table.bounds;
        let first = table.cursor.is_none();
        if !first {
            mt = 0.;
        }
        let narrowest = if first { minimum } else { table.unit.inline } + ml + mr;
        let mut preferred = widest;
        self.corridor(x, width, 1., narrowest);
        let mut y = self.cursor_block;
        for _ in 0..RETRIES {
            check_cancelled(control)?;
            let (_, room, next) = self.space_at(y, 1., x, width);
            let inline = if first {
                preferred.min(room - ml - mr).max(minimum)
            } else {
                table.unit.inline
            };
            let outer = inline + ml + mr;
            if room + 0.001 < outer
                && let Some(end) = next
            {
                y = end;
                preferred = widest;
                continue;
            }
            let budget = self.flow_bottom() - y - mt;
            let automatic = first && place.declared.is_none();
            let shrunk = automatic && !self.floats.is_empty() && inline + 0.001 < widest;
            let unit = Unit {
                inline,
                ..table.unit
            };
            let slice = if self.allow_breaks && budget < 1. {
                None
            } else {
                let cursor = table.cursor.as_ref();
                let top = y + mt;
                let probe = if shrunk {
                    Probe::DeferTallRows
                } else {
                    Probe::Normal
                };
                let slice = self.flow_fragment_at(top, unit, cursor, budget, mb, probe, control)?;
                if slice.is_none() && y <= self.margin + 0.001 && !shrunk {
                    self.unfit = true;
                    return Err(Error::limit(
                        "Table fragment contains an item larger than a page",
                    ));
                }
                slice
            };
            let Some(mut slice) = slice else {
                self.beside = Some(table);
                self.advance_floats(control)?;
                return Ok(false);
            };
            let Some(fragment) = slice.fragment.take() else {
                return Ok(true);
            };
            let height = mt + fragment.block + if slice.finished { mb } else { 0. };
            let (mut left, room, next) = self.space_at(y, height, x, width);
            if room + 0.001 < outer {
                let Some(end) = next else {
                    return Err(Error::limit(
                        "Table fragment exceeds its containing inline extent",
                    ));
                };
                // Retry a narrower automatic table before committing columns.
                if automatic && room >= narrowest - 0.001 {
                    preferred = preferred.min(room - ml - mr).max(minimum);
                } else {
                    y = end;
                    preferred = widest;
                }
                continue;
            }
            if place.auto_start {
                left += (room - outer).max(0.) / if place.auto_end { 2. } else { 1. };
            }
            self.open_page_at(node);
            self.paste(fragment, node, [left + ml, y + mt], 0., true);
            self.cursor_block = y + height;
            if slice.finished {
                let end = self.source.end(node).unwrap_or_default();
                self.last_offset = self.last_offset.max(end);
                self.pending_break_after |= st.page_break_after && self.allow_breaks;
                return Ok(true);
            }
            table.unit = unit;
            table.cursor = Some(slice.cursor);
            self.beside = Some(table);
            self.advance_floats(control)?;
            return Ok(false);
        }
        Err(Error::limit("Table BFC fitting retry limit exceeded"))
    }

    /// Copy a finished layout to physical page coordinates.
    pub(super) fn append_fragment(&mut self, layout: Layout, dx: f32, dy: f32) {
        let glyph_start = self.glyphs.len();
        let line_start = self.lines.len();
        if let Some(page) = layout.pages.first() {
            self.open_page(page.start);
        }
        for mut rect in layout.boxes {
            rect.page = self.page;
            rect.x += dx;
            rect.y += dy;
            self.push_box(rect);
        }
        let pi = self.current_page_index();
        let page = &mut self.pages[pi];
        for mut glyph in layout.glyphs {
            glyph.page = self.page;
            glyph.x += dx;
            glyph.baseline += dy;
            let inline = if glyph.flags & GLYPH_VERTICAL != 0 {
                dy
            } else {
                dx
            };
            glyph.clip_left += inline;
            glyph.clip_right += inline;
            self.glyphs.push(glyph);
        }
        for mut line in layout.lines {
            line.page = self.page;
            line.glyph_start += glyph_start;
            line.x += dx;
            line.y += dy;
            page.line_count += 1;
            page.end = page.end.max(line.end);
            self.lines.push(line);
        }
        for mut block in layout.blocks {
            block.page = self.page;
            block.line_start += line_start;
            self.chapter_started &= !block.starts_chapter;
            self.cur_chapter = self.cur_chapter.max(block.chapter_index);
            self.blocks.push(block);
        }
    }
}
