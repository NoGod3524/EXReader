// SPDX-License-Identifier: MIT

//! Float margin boxes and available inline space in a formatting context.
use super::fragment::Unit;
use super::table::sizing::{measure_inline_atoms_intrinsic, measure_node_intrinsic};
use super::*;

const RETRIES: usize = 256;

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

    pub(super) fn can_keep_inline(
        &self,
        batch: &[InlineAtom],
        parent: &ComputedStyle,
        float: &ComputedStyle,
        width: f32,
        control: Option<&Control<'_>>,
    ) -> Result<bool> {
        if float.float_side == FloatSide::None
            || batch.is_empty()
            || self.writing_mode.is_vertical()
        {
            return Ok(false);
        }
        let reserved = match float.width {
            CssLength::Px(px) => px,
            CssLength::Percent(p) => width * p / 100.0,
            CssLength::Auto => return Ok(false),
        };
        let (_, text) = measure_inline_atoms_intrinsic(self, batch, parent, false, control)?;
        Ok(text + reserved <= width + 0.01)
    }

    fn placed_box(&self, st: &ComputedStyle, basis: f32) -> PlacedBox {
        let sides = logical_sides(self.writing_mode);
        let used = |value: CssLength| match value {
            CssLength::Px(px) => Some(px.max(0.)),
            CssLength::Percent(p) => Some((basis * p / 100.).max(0.)),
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
                    let padding = st.padding_pct[i].map_or(st.padding[i], |p| basis * p / 100.);
                    padding.max(0.) + border_width(st.borders[i])
                })
                .sum()
        };
        let (inline, limit) = if self.writing_mode.is_vertical() {
            (st.height, CssLength::Auto)
        } else {
            (st.width, st.max_width)
        };
        PlacedBox {
            margin: sides.map(|i| {
                if st.margin_auto[i] {
                    0.
                } else if st.margin_pct[i] != 0. {
                    (st.margin_pct[i] * basis / 100.).max(0.)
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

    /// Narrowest and preferred border box of a block, with its percentage
    /// padding resolved against `basis`.
    fn preferred_box(
        &self,
        node: usize,
        basis: f32,
        control: Option<&Control<'_>>,
    ) -> Result<(f32, f32)> {
        let vertical = self.writing_mode.is_vertical();
        let (min, max) = measure_node_intrinsic(self, node, vertical, control)?;
        let st = self.source.style(node);
        let boxed = matches!(
            st.display,
            CssDisplay::Block | CssDisplay::ListItem | CssDisplay::InlineBlock
        );
        let sides = logical_sides(self.writing_mode);
        let mut shift = 0.;
        for i in [sides[1], sides[3]] {
            if boxed {
                shift -= st.margin[i].max(0.);
            }
            if let Some(p) = st.padding_pct[i] {
                shift += (basis * p / 100.).max(0.) - st.padding[i].max(0.);
            }
            // A floating inline element generates a block of its own.
            if st.display == CssDisplay::Inline {
                shift += st.padding[i].max(0.) + border_width(st.borders[i]);
            }
        }
        Ok(((min + shift).max(1.), (max + shift).max(1.)))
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

    fn add_float(&mut self, side: FloatSide, x: f32, y: f32, width: f32, height: f32) {
        self.floats.push(FloatRect {
            side,
            start_pos: y,
            end_pos: y + height,
            x,
            width,
        });
        self.float_peak = self.float_peak.max(self.floats.len());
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
        let vertical = self.writing_mode.is_vertical();
        let sides = logical_sides(self.writing_mode);
        let place = self.placed_box(st, width);
        let [mt, mr, mb, ml] = place.margin;
        let inset = sides.map(|i| {
            let padding = st.padding_pct[i].map_or(st.padding[i], |p| width * p / 100.);
            padding.max(0.) + border_width(st.borders[i])
        });
        let around = ml + mr + inset[1] + inset[3];
        let content = (width - around)
            .min(place.limit.map_or(width, |v| v - inset[1] - inset[3]))
            .max(1.);
        let mut image = st.clone();
        image.max_width = CssLength::Auto;
        if let Some(declared) = place.declared.filter(|_| !vertical) {
            image.width = CssLength::Px((declared - inset[1] - inset[3]).min(content));
        }
        let room = (self.flow_room() - mt - mb - inset[0] - inset[2]).max(1.);
        let size = self.image_size(node, &image, vertical, content, room, room);
        let outer = size.inline + around;
        let height = (size.block + inset[0] + inset[2] + mt + mb).max(1.);
        let Some((_, y)) = self.float_slot(outer, height, st.clear_side, x, width)? else {
            self.advance_floats(control)?;
            return Ok(false);
        };
        let (mut left, space, _) = self.space_at(y, height, x, width);
        if pending > 0. && y <= self.cursor_block && pending > space - outer + 0.001 {
            self.flush_batch(self.frames.len() - 2, true, control)?;
            return Ok(false);
        }
        if st.float_side == FloatSide::Right {
            left += (space - outer).max(0.);
        }
        self.open_page_at(node);
        let saved = self.cursor_block;
        if st.background != 0 || st.borders.iter().any(|b| border_width(*b) > 0.) {
            self.cursor_block = y + height - mb;
            self.finalize_open_block(
                &OpenBlockBox {
                    node,
                    inline_start: left + ml,
                    inline_size: outer - ml - mr,
                    start_pos: y + mt,
                    box_insert_at: self.boxes.len(),
                    st: st.clone(),
                },
                true,
            );
        }
        self.cursor_block = y + mt + inset[0];
        self.push_image(node, left + ml + inset[3], size);
        self.cursor_block = saved;
        self.note_inline(left + outer);
        self.add_float(st.float_side, left, y, outer, height);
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
            return Err(Error::limit("Float nesting exceeds 8 levels"));
        }
        self.prune_floats();
        if self.live_float_count() >= self.float_budget {
            return Err(Error::limit("Layout exceeds 128 floating cursors"));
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
            let (minimum, preferred) = self.preferred_box(node, width, control)?;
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
        };
        let Some(mut slice) = self.flow_fragment(unit, None, room, 0., false, control)? else {
            return Err(Error::limit(
                "Floating content contains an item larger than a page",
            ));
        };
        let Some(first) = &slice.fragment else {
            return Err(Error::format("Floating unit has no fragment"));
        };
        let long = self.allow_breaks && (!slice.finished || first.block + mt + mb > room + 0.01);
        let outer = unit.inline.max(first.inline) + ml + mr;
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
            let budget = room - y - mt;
            // Reuse the initial probe when it already has this exact extent.
            if (budget - room).abs() > 0.001 || slice.finished {
                let Some(next) = self.flow_fragment(unit, None, budget, mb, false, control)? else {
                    if y > 0.001 {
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
        if pending > 0. && y <= self.cursor_block && pending > space - outer + 0.001 {
            self.flush_batch(self.frames.len() - 2, true, control)?;
            return Ok(false);
        }
        if st.float_side == FloatSide::Right {
            left += (space - outer).max(0.);
        }
        self.open_page_at(node);
        self.paste(fragment, node, left + ml, y + mt);
        if height > 0. {
            self.add_float(st.float_side, left, y, outer, height);
        }
        // The surrounding flow continues behind the whole float.
        let end = self.source.end(node).unwrap_or_default();
        self.last_offset = self.last_offset.max(end);
        if !slice.finished {
            self.pending_floats.push(PendingFloat {
                side: st.float_side,
                unit,
                outer,
                margins: [ml, mb],
                x,
                width,
                inset: self.open_bottom_inset(),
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
    fn nested_count(&self) -> usize {
        self.cursor
            .pending_floats
            .iter()
            .map(|f| 1 + f.nested_count())
            .sum()
    }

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
    pub(super) fn live_float_count(&self) -> usize {
        self.floats.len().max(self.pending_floats.len())
            + self
                .pending_floats
                .iter()
                .map(PendingFloat::nested_count)
                .sum::<usize>()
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

    /// Continue unfinished floats at the top of a new page.
    fn resume_floats(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        let mut index = 0;
        while index < self.pending_floats.len() {
            check_cancelled(control)?;
            let flow = self.pending_floats[index].clone();
            let bottom = self.block_capacity() - flow.inset;
            let slot = self.float_slot(flow.outer, 1., ClearSide::None, flow.x, flow.width)?;
            let Some((_, y)) = slot else {
                break;
            };
            let [ml, mb] = flow.margins;
            let cursor = Some(&flow.cursor);
            let slice = self.flow_fragment(flow.unit, cursor, bottom - y, mb, false, control)?;
            let Some(slice) = slice else {
                if y > 0.001 {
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
                // A line which did not fit was already read. Otherwise the
                // page starts where the previous one stopped reading.
                let read = flow.cursor.last_offset;
                let start = fragment.layout.pages.first().map_or(read, |p| p.start);
                self.open_page(if flow.cursor.resume.is_some() {
                    read.max(start)
                } else {
                    read
                });
                self.paste(fragment, flow.unit.node, left + ml, y);
                if height > 0. {
                    self.add_float(flow.side, left, y, flow.outer, height);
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

    pub(super) fn clear_pending(
        &mut self,
        clear: ClearSide,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        while self.wait_for_float(clear) {
            self.advance_floats(control)?;
        }
        self.clear_floats(clear);
        Ok(())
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
            self.preferred_box(node, width, control)?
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
            let budget = self.flow_room() - y - mt;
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
                let slice = self.flow_fragment(unit, cursor, budget, mb, shrunk, control)?;
                if slice.is_none() && y <= 0.001 && !shrunk {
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
            self.paste(fragment, node, left + ml, y + mt);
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
            page.start = page.start.min(glyph.start);
            page.end = page.end.max(glyph.end);
            self.glyphs.push(glyph);
        }
        for mut line in layout.lines {
            line.page = self.page;
            line.glyph_start += glyph_start;
            line.x += dx;
            line.y += dy;
            self.lines.push(line);
            page.line_count += 1;
        }
        for mut block in layout.blocks {
            block.page = self.page;
            block.line_start += line_start;
            self.blocks.push(block);
        }
    }
}
