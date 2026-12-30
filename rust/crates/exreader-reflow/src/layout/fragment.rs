// SPDX-License-Identifier: MIT

//! Independent formatting contexts placed into a page one fragment at a time.
//! Floats, tables beside them and table cells keep their own cursor, so each
//! continues on the next page without cropping lines at a shared cut.
use super::*;
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

/// A definite block's trial starts with a fresh frame and no floats. Its
/// source, styles and font configuration stay fixed within the page.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DefiniteCheck {
    node: usize,
    inline: u32,
    block: u32,
    mode: WritingMode,
    float_depth: usize,
    context_depth: usize,
    overflow: bool,
}

/// Keep only recent successes. Nested column sizing and row placement can
/// otherwise validate the same descendants a second time at every level.
type RecentChecks = RefCell<[Option<DefiniteCheck>; 16]>;

struct TrialCell {
    key: DefiniteCheck,
    fragment: Fragment,
}

#[derive(Clone, Default)]
pub(super) struct DefiniteChecks {
    widths: OnceCell<Rc<RecentChecks>>,
    // Set on a temporary validation builder and its descendants only.
    cell: Option<Rc<RefCell<Option<TrialCell>>>>,
}

impl DefiniteChecks {
    // The array and the two reference counters occupy one allocation.
    const BYTES: usize = size_of::<RecentChecks>() + 2 * size_of::<usize>();

    pub(super) fn bytes(&self) -> usize {
        self.widths.get().map_or(0, |_| Self::BYTES)
            + self.cell.as_ref().map_or(0, |entry| {
                size_of::<RefCell<Option<TrialCell>>>()
                    + 2 * size_of::<usize>()
                    + entry
                        .borrow()
                        .as_ref()
                        .map_or(0, |c| c.fragment.layout.memory_size())
            })
    }
}

/// The root block of a local context. Its margins and assigned inline size
/// belong to the context which places it.
#[derive(Clone, Copy)]
pub(super) struct Root {
    /// Declared outer block extent.
    declared: Option<f32>,
    /// Part of the declared extent used on finished pages.
    consumed: f32,
    /// The context has its own writing mode and keeps its margins.
    context: bool,
    pub(super) floating: bool,
    /// A collapsed grid paints the borders of this cell.
    pub(super) shared: bool,
}

impl Root {
    pub(super) fn context() -> Self {
        Self {
            declared: None,
            consumed: 0.,
            context: true,
            floating: false,
            shared: false,
        }
    }
}

/// One page of a local context and the area it occupies.
#[derive(Clone)]
pub(super) struct Fragment {
    pub(super) layout: Layout,
    pub(super) block: f32,
    pub(super) inline: f32,
    /// First line or table baseline on the block axis.
    pub(super) baseline: Option<f32>,
}

impl Fragment {
    pub(super) fn new(layout: Layout, extent: PageExtent) -> Self {
        Self {
            layout,
            block: extent.block,
            inline: extent.inline,
            baseline: extent.baseline,
        }
    }
}

/// A split cell can postpone a float together with its pending line.
/// Report that retry separately from other reasons to advance a page.
pub(super) enum Probe<'a> {
    Normal,
    DeferTallRows,
    SplitCell(&'a mut bool),
}

/// A laid out fragment with the cursor behind it.
pub(super) struct Slice {
    pub(super) fragment: Option<Fragment>,
    pub(super) cursor: Arc<FlowCheckpoint>,
    pub(super) finished: bool,
    /// Source offset behind the content read so far.
    pub(super) read: usize,
}

/// How a context is opened. Percentages resolve against the parent block.
#[derive(Clone, Copy)]
pub(super) struct Unit {
    pub(super) node: usize,
    pub(super) inline: f32,
    pub(super) basis: f32,
    /// Block extent of the viewport for content with another writing mode.
    pub(super) fixed: Option<f32>,
    /// Half lines of a collapsed grid which replace the borders of a cell.
    pub(super) borders: Option<[f32; 4]>,
}

pub(super) fn too_small() -> Error {
    Error::limit("Unbreakable content exceeds page height")
}

impl FlowBuilder<'_> {
    pub(super) fn block_extent(&self) -> f32 {
        if self.writing_mode.is_vertical() {
            self.page_w
        } else {
            self.page_h
        }
    }

    /// Block extent of an empty page inside the open blocks.
    pub(super) fn flow_room(&self) -> f32 {
        self.block_extent() - 2. * self.margin - self.bottom_inset
    }

    /// Last block position inside the open blocks of a page.
    pub(super) fn flow_bottom(&self) -> f32 {
        self.block_extent() - self.margin - self.bottom_inset
    }

    /// Physical rectangle at a position on the inline and block axes.
    pub(super) fn physical(&self, [x, y]: [f32; 2], [width, height]: [f32; 2]) -> [f32; 4] {
        match self.writing_mode {
            WritingMode::HorizontalTb => [x, y, width, height],
            WritingMode::VerticalRl => [self.origin_x - y - height, x, height, width],
            WritingMode::VerticalLr => [y, x, height, width],
        }
    }

    /// Whether content of `height` can be placed at `y` on this page. Taller
    /// content than an empty page fails, or defers the enclosing fragment.
    pub(super) fn page_fits(&mut self, y: f32, height: f32) -> Result<bool> {
        if !self.allow_breaks {
            return Ok(true);
        }
        let room = self.flow_room();
        if height > room + 0.01 {
            self.unfit = true;
            return Err(too_small());
        }
        Ok(y <= self.margin || y + height <= self.flow_bottom())
    }

    /// Whether the subtree contains a block set across the current flow.
    pub(super) fn has_orthogonal_flow(&self, node: usize) -> bool {
        let mut at = node;
        loop {
            let st = self.source.style(at);
            let visible = st.display != CssDisplay::None;
            if visible && st.writing_mode.is_vertical() != self.writing_mode.is_vertical() {
                return true;
            }
            if visible && let Some(child) = self.source.first_child(at) {
                at = child;
                continue;
            }
            loop {
                if at == node {
                    return false;
                }
                if let Some(next) = self.source.next_sibling(at) {
                    at = next;
                    break;
                }
                let Some(parent) = self.source.parent(at) else {
                    return false;
                };
                at = parent;
            }
        }
    }

    /// Record the inline extent used on this page, including the padding
    /// and margins which follow the current block.
    pub(super) fn note_inline(&mut self, end: f32) {
        self.used_inline = self.used_inline.max(end + self.inline_end);
    }

    /// Paginated fragments keep the containing page's size across retries.
    /// A whole unpaginated unit measures against its own available room,
    /// after the containing block's insets.
    fn block_reference(&self) -> f32 {
        if self.allow_breaks && self.page_reference > 0. {
            self.page_reference
        } else {
            self.flow_room()
        }
    }

    fn root_frame(&self, unit: Unit) -> (FlowFrame, Root) {
        let vertical = self.writing_mode.is_vertical();
        let mut st = self.source.style(unit.node).clone();
        for (padding, percent) in st.padding.iter_mut().zip(st.padding_pct) {
            if let Some(p) = percent {
                *padding = share(p, unit.basis);
            }
        }
        st.padding_pct = [None; 4];
        if let Some(borders) = unit.borders {
            let sides = floats::logical_sides(self.writing_mode);
            for (side, width) in sides.into_iter().zip(borders) {
                st.padding[side] = st.padding[side].max(0.) + width;
                st.borders[side] = BorderSide::default();
            }
        }
        let sides = if vertical { [1, 3] } else { [0, 2] };
        let insets: f32 = sides
            .into_iter()
            .map(|i| st.padding[i].max(0.) + border_width(st.borders[i]))
            .sum();
        let block = match if vertical { st.width } else { st.height } {
            CssLength::Px(v) => Some(v.max(0.)),
            CssLength::Percent(p) => Some(share(p, self.block_reference())),
            CssLength::Auto => None,
        };
        let declared = block
            .map(|v| v + insets)
            .filter(|_| st.float_side != FloatSide::None);
        let declared_inline = if vertical { st.height } else { st.width };
        (st.width, st.height) = (CssLength::Auto, CssLength::Auto);
        if st.display == CssDisplay::Table {
            // Keep an explicit inline size filled so fixed-layout and
            // percentage tables do not shrink again; leave `auto` automatic so
            // percentage cell padding re-resolves like the native table path.
            let content = unit.inline - table::sizing::table_frame(&st, vertical);
            let inline = match declared_inline {
                CssLength::Auto => CssLength::Auto,
                _ => CssLength::Px(content.max(0.)),
            };
            let block = block.map_or(CssLength::Auto, CssLength::Px);
            (st.width, st.height) = if vertical {
                (block, inline)
            } else {
                (inline, block)
            };
        }
        (st.max_width, st.max_height) = (CssLength::Auto, CssLength::Auto);
        st.margin = [0.; 4];
        st.margin_pct = [0.; 4];
        st.margin_auto = [false; 4];
        let floating = std::mem::take(&mut st.float_side) != FloatSide::None;
        st.clear_side = ClearSide::None;
        st.page_break_before = false;
        st.page_break_after = false;
        let mut frame = FlowFrame::new(unit.node, 0., unit.inline, st);
        frame.title_seen = true;
        (
            frame,
            Root {
                declared,
                consumed: 0.,
                context: false,
                floating,
                shared: unit.borders.is_some(),
            },
        )
    }

    /// Lay out the next page of a local context in `budget`, leaving `bottom`
    /// free below its last page. `None` reports content which cannot start in
    /// the budget. The source cursor is not changed in either case.
    /// Lay out a fragment which starts at `y`. Unbreakable content of a
    /// fragment below the top of a page can still move to the next one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn flow_fragment_at(
        &mut self,
        y: f32,
        unit: Unit,
        source: Option<&Arc<FlowCheckpoint>>,
        budget: f32,
        bottom: f32,
        probe: Probe<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Slice>> {
        let outer = std::mem::replace(&mut self.cursor_block, y);
        let slice = self.flow_fragment(unit, source, budget, bottom, probe, control);
        self.cursor_block = outer;
        slice
    }

    pub(super) fn flow_fragment(
        &self,
        unit: Unit,
        source: Option<&Arc<FlowCheckpoint>>,
        budget: f32,
        bottom: f32,
        probe: Probe<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Slice>> {
        let vertical = self.writing_mode.is_vertical();
        let mut extent = budget;
        for _ in 0..2 {
            if self.allow_breaks && extent < 1. {
                return Ok(None);
            }
            let block = unit.fixed.unwrap_or(extent).max(1.);
            let mut config = self.config.clone();
            config.page.margin = 0.;
            (config.page.width, config.page.height) = if vertical {
                (block, unit.inline.max(1.))
            } else {
                (unit.inline.max(1.), block)
            };
            let mut sub = self.sub_builder(config, self.writing_mode);
            sub.origin_x = 0.;
            sub.float_depth = self.float_depth + 1;
            sub.streaming = true;
            sub.stream_started = true;
            sub.allow_breaks = self.allow_breaks;
            sub.defer_tall_rows = matches!(probe, Probe::DeferTallRows);
            sub.page_reference = self.block_reference();
            if let Some(source) = source {
                let assets = sub.page_images.take();
                sub.restore_checkpoint(FlowCheckpoint::clone(source));
                sub.page_images = assets;
            } else {
                let (frame, root) = self.root_frame(unit);
                sub.root = Some(root);
                sub.frames.push(frame);
            }
            sub.postponable =
                self.allow_breaks && (self.postponable || self.cursor_block > self.margin + 0.01);
            let page = match sub.advance_page(control) {
                Ok(page) => page,
                Err(_) if sub.unfit => return Ok(None),
                Err(error) if sub.unfit_float && sub.postponable => {
                    if let Probe::SplitCell(postponed) = probe {
                        *postponed = true;
                        return Ok(None);
                    }
                    return Err(error);
                }
                Err(error) => return Err(error),
            };
            let finished = sub.final_emitted;
            let area = sub.page_extent;
            let slice = Slice {
                finished,
                read: if finished {
                    self.source.end(unit.node).unwrap_or(sub.last_offset)
                } else {
                    sub.last_offset
                },
                cursor: Arc::new(sub.checkpoint()),
                fragment: page.map(|layout| Fragment::new(layout, area)),
            };
            let used = slice.fragment.as_ref().map_or(0., |f| f.block);
            if !self.allow_breaks
                || slice.fragment.is_none()
                || used + if finished { bottom } else { 0. } <= budget + 0.01
            {
                return Ok(Some(slice));
            }
            if unit.fixed.is_none() && finished && used <= budget + 0.01 && bottom > 0. {
                extent = budget - bottom;
                continue;
            }
            return Ok(None);
        }
        Ok(None)
    }

    fn check_key(&self, node: usize, width: f32) -> DefiniteCheck {
        DefiniteCheck {
            node,
            inline: width.to_bits(),
            block: self.flow_room().to_bits(),
            mode: self.writing_mode,
            float_depth: self.float_depth,
            context_depth: self.context_depth,
            overflow: self.table_float_overflow(),
        }
    }

    /// A definite inline size ends intrinsic measurement. Its descendants
    /// are laid out against that size before the next column is visited.
    /// Discard their positions since the final grid can still shrink the cell.
    pub(super) fn measure_definite(
        &self,
        node: usize,
        width: f32,
        style: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if self.source.first_child(node).is_none() {
            return Ok(());
        }
        check_cancelled(control)?;
        let block = self.flow_room().max(1.);
        let key = self.check_key(node, width);
        let checks = self.definite_checks_for_page()?;
        if checks.is_some_and(|checks| checks.borrow().contains(&Some(key))) {
            return Ok(());
        }
        let mut config = self.config.clone();
        config.page.margin = 0.;
        (config.page.width, config.page.height) = if self.writing_mode.is_vertical() {
            (block, width)
        } else {
            (width, block)
        };
        let mut sub = self.sub_builder(config, self.writing_mode);
        sub.origin_x = 0.;
        sub.streaming = true;
        sub.stream_started = true;
        sub.float_depth = self.float_depth + 1;
        sub.root = Some(Root::context());
        // Share at most one unbroken cell during this width trial only.
        // A parent's trial often places exactly the cell its child just
        // measured. Paged placement always rebuilds its own continuation.
        if checks.is_some() && control.is_none() && self.source.has_resident_text() {
            sub.definite_checks.cell.get_or_insert_with(Rc::default);
        }
        let mut st = style.clone();
        // The box itself participated in the intrinsic flow as a block.
        st.float_side = FloatSide::None;
        sub.frames.push(FlowFrame::new(node, 0., width, st));
        sub.advance_page(control)?;
        if let Some(checks) = checks {
            let mut recent = checks.borrow_mut();
            recent.rotate_right(1);
            recent[0] = Some(key);
        }
        Ok(())
    }

    fn definite_checks_for_page(&self) -> Result<Option<&RecentChecks>> {
        // User callbacks can produce a different result on a subsequent call.
        if self.config.decode_image.is_some()
            || self
                .config
                .hyphenator
                .as_ref()
                .is_some_and(|h| !h.native_patterns())
        {
            return Ok(None);
        }
        if let Some(checks) = self.definite_checks.widths.get() {
            return Ok(Some(checks));
        }
        let live = self.continuation_bytes() + DefiniteChecks::BYTES;
        if let Err(error) = self.source.check_workspace(live, 0) {
            // An optional shortcut must not block an otherwise valid probe.
            if error.status == exreader_core::error::Status::Limit {
                return Ok(None);
            }
            return Err(error);
        }
        Ok(Some(self.definite_checks.widths.get_or_init(Rc::default)))
    }

    /// Lay out a whole local context without page breaks.
    pub(super) fn flow_unit(
        &mut self,
        unit: Unit,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Fragment>> {
        // A complete cell starts without a cursor. Limit reuse to the
        // ordinary grid, where the inline size is also the padding basis.
        let trial = self
            .definite_checks
            .cell
            .as_ref()
            .filter(|_| {
                !self.allow_breaks
                    && unit.fixed.is_none()
                    && unit.borders.is_none()
                    && unit.inline.to_bits() == unit.basis.to_bits()
            })
            .map(|cell| (cell, self.check_key(unit.node, unit.inline)));
        if let Some((cell, key)) = trial
            && let Some(hit) = cell.borrow().as_ref()
            && hit.key == key
        {
            return Ok(Some(hit.fragment.clone()));
        }
        let paged = std::mem::replace(&mut self.allow_breaks, false);
        let slice = self.flow_fragment(unit, None, self.flow_room(), 0., Probe::Normal, control);
        self.allow_breaks = paged;
        let mut fragment = slice?.and_then(|slice| slice.fragment);
        if let (Some((cell, key)), Some(measured)) = (trial, &mut fragment)
            && measured.layout.paints.is_empty()
        {
            // A trial reads only line and box geometry. Discard its ink
            // before pasting the cell into every enclosing trial table.
            // Keep the lines, baselines, offsets and semantic ranges.
            measured.layout.glyphs = Vec::new();
            for line in &mut measured.layout.lines {
                line.glyph_start = 0;
                line.glyph_count = 0;
            }
            if measured.layout.memory_size() <= 512 * 1024 {
                *cell.borrow_mut() = Some(TrialCell {
                    key,
                    fragment: measured.clone(),
                });
            }
        }
        Ok(fragment)
    }

    /// Close the root block. Its floats and declared extent can need further
    /// pages, which are requested by returning `false`.
    pub(super) fn close_root(&mut self, control: Option<&Control<'_>>) -> Result<bool> {
        let Some(root) = self.root else {
            return Ok(true);
        };
        if !self.pending_floats.is_empty() {
            self.advance_floats(control)?;
            return Ok(false);
        }
        self.clear_floats(ClearSide::Both);
        if let Some(declared) = root.declared {
            let node = self.frames.last().map(|frame| frame.node);
            if let Some(node) = node {
                self.open_page_at(node);
            }
            let remaining = declared - root.consumed;
            if self.allow_breaks && remaining > self.block_capacity() + 0.01 {
                self.cursor_block = self.flow_bottom();
                self.advance_floats(control)?;
                return Ok(false);
            }
            let end = self.frames.last().map_or(0., |frame| frame.pad_b);
            self.cursor_block = self.cursor_block.max(remaining - end);
        }
        Ok(true)
    }

    /// Account for the page being sealed, before its cursor is reset.
    pub(super) fn measure_page(&mut self, partial: bool) -> PageExtent {
        let mut block = self.cursor_block;
        if partial && self.root.is_some_and(|root| !root.context) && self.allow_breaks {
            block = block.max(self.block_extent());
        }
        let page = self.pages[self.current_page_index()];
        for b in &self.boxes[page.box_start..] {
            let end = match self.writing_mode {
                WritingMode::HorizontalTb => b.y + b.height,
                WritingMode::VerticalRl => self.origin_x - b.x,
                WritingMode::VerticalLr => b.x + b.width,
            };
            block = block.max(end);
        }
        if partial {
            let used = self.block_capacity() - self.frames.first().map_or(0., |f| f.pad_b);
            if let Some(root) = &mut self.root {
                root.consumed += used;
            }
        }
        PageExtent {
            block,
            inline: self.used_inline,
            baseline: self.page_baseline,
        }
    }

    /// Copy a fragment to logical coordinates of this page, `inset` behind its
    /// place on the block axis. Content in the flow can supply the first
    /// baseline of the page.
    pub(super) fn paste(
        &mut self,
        fragment: Fragment,
        node: usize,
        [x, y]: [f32; 2],
        inset: f32,
        in_flow: bool,
    ) {
        let layout = &fragment.layout;
        let vertical = self.writing_mode.is_vertical();
        let across = layout.writing_mode.is_vertical() != vertical;
        let (inline, block) = if across {
            (fragment.block, fragment.inline)
        } else {
            (fragment.inline, fragment.block)
        };
        let (mut dx, mut dy) = match self.writing_mode {
            WritingMode::HorizontalTb => (x, y),
            WritingMode::VerticalRl => (self.origin_x - y - block, x),
            WritingMode::VerticalLr => (y, x),
        };
        if layout.writing_mode == WritingMode::VerticalRl {
            dx += fragment.block;
        }
        match self.writing_mode {
            WritingMode::HorizontalTb => dy += inset,
            WritingMode::VerticalRl => dx -= inset,
            WritingMode::VerticalLr => dx += inset,
        }
        if in_flow
            && !across
            && self.page_baseline.is_none()
            && let Some(baseline) = fragment.baseline
        {
            let flipped = layout.writing_mode != self.writing_mode;
            let baseline = if flipped { block - baseline } else { baseline };
            self.page_baseline = Some(y + inset + baseline);
        }
        self.note_inline(x + inline);
        if let Some(page) = layout.pages.first() {
            let (start, end) = (page.start, page.end);
            self.open_page(start);
            let at = self.current_page_index();
            let limit = self.source.end(node).unwrap_or(end);
            let page = &mut self.pages[at];
            page.start = page.start.min(start);
            page.end = page.end.max(end.min(limit));
        }
        self.append_fragment(fragment.layout, dx, dy);
    }
}

/// Occupied extents of one finished page.
#[derive(Clone, Copy, Default)]
pub(super) struct PageExtent {
    pub(super) block: f32,
    pub(super) inline: f32,
    pub(super) baseline: Option<f32>,
}

impl FlowBuilder<'_> {
    /// Append a box given in logical coordinates of the flow.
    pub(super) fn flow_box(&mut self, mut b: LayoutBox) {
        [b.x, b.y, b.width, b.height] = self.physical([b.x, b.y], [b.width, b.height]);
        self.push_box(b);
    }

    /// Paint four independent sides of a box given in logical coordinates.
    pub(super) fn flow_borders(
        &mut self,
        node: usize,
        borders: [BorderSide; 4],
        [x, y]: [f32; 2],
        [width, height]: [f32; 2],
    ) {
        let sides = floats::logical_sides(self.writing_mode).map(|side| borders[side]);
        let [top, right, bottom, left] = sides.map(border_width);
        let inner = (height - top - bottom).max(0.);
        for (side, at, size) in [
            (sides[0], [x, y], [width, top]),
            (sides[2], [x, y + height - bottom], [width, bottom]),
            (sides[3], [x, y + top], [left, inner]),
            (sides[1], [x + width - right, y + top], [right, inner]),
        ] {
            self.flow_edge(node, side, at, size);
        }
    }

    /// Paint one border side as solid rectangles. Dash patterns scale with
    /// the border, and a double line leaves its middle third free.
    pub(super) fn flow_edge(
        &mut self,
        node: usize,
        side: BorderSide,
        [x, y]: [f32; 2],
        [width, height]: [f32; 2],
    ) {
        let line = border_width(side);
        if line <= 0. || side.color.trailing_zeros() >= 8 || width <= 0. || height <= 0. {
            return;
        }
        let along = width >= height;
        let border_color = self.uniform_border(node).map_or(0, |side| side.color);
        let mut strip = |x: f32, y: f32, width: f32, height: f32| {
            self.flow_box(LayoutBox {
                kind: BoxKind::Block,
                node,
                page: self.page,
                resource: usize::MAX,
                start: self.source.start(node).unwrap_or(self.last_offset),
                end: self.source.end(node).unwrap_or(self.last_offset),
                x,
                y,
                width,
                height,
                border_width: 0.,
                background: side.color,
                border_color,
                flags: BOX_BORDER,
            });
        };
        match side.style {
            BorderStyle::Dashed | BorderStyle::Dotted => {
                let dash = if side.style == BorderStyle::Dotted {
                    line
                } else {
                    3. * line
                };
                let length = if along { width } else { height };
                let mut at = 0.;
                for _ in 0..4096 {
                    if at >= length {
                        break;
                    }
                    let part = dash.min(length - at);
                    if along {
                        strip(x + at, y, part, height);
                    } else {
                        strip(x, y + at, width, part);
                    }
                    at += dash + 2. * line;
                }
            }
            BorderStyle::Double => {
                let third = line / 3.;
                if along {
                    strip(x, y, width, third);
                    strip(x, y + 2. * third, width, third);
                } else {
                    strip(x, y, third, height);
                    strip(x + 2. * third, y, third, height);
                }
            }
            _ => strip(x, y, width, height),
        }
    }
}

impl FlowFrame {
    pub(super) fn new(node: usize, avail_x: f32, avail_w: f32, st: ComputedStyle) -> Self {
        Self {
            node,
            avail_x,
            avail_w,
            inner_x: 0.,
            inner_w: 0.,
            st,
            phase: FramePhase::Enter,
            start_page: 0,
            start_pos: 0.,
            min_block_size: 0.,
            pad_b: 0.,
            mb: 0.,
            inline_end: 0.,
            min_inline: 0.,
            has_open_box: false,
            title_seen: false,
            inline_batch: Vec::new(),
            batch_first: true,
            batch_before: [None; 2],
            batch_han: [false; 2],
            batch_held: false,
            deferred_table_float: false,
        }
    }
}
