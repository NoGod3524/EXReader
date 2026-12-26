// SPDX-License-Identifier: MIT

//! Independent formatting contexts placed into a page one fragment at a time.
//! Floats, tables beside them and table cells keep their own cursor, so each
//! continues on the next page without cropping lines at a shared cut.
use super::*;

/// The root block of a local context. Its margins and assigned inline size
/// belong to the context which places it.
#[derive(Clone, Copy)]
pub(super) struct Root {
    /// Declared outer block extent.
    declared: Option<f32>,
    /// Part of the declared extent used on finished pages.
    consumed: f32,
}

/// One page of a local context and the area it occupies.
pub(super) struct Fragment {
    pub(super) layout: Layout,
    pub(super) block: f32,
    pub(super) inline: f32,
}

/// A laid out fragment with the cursor behind it.
pub(super) struct Slice {
    pub(super) fragment: Option<Fragment>,
    pub(super) cursor: Arc<FlowCheckpoint>,
    pub(super) finished: bool,
}

/// How a context is opened. Percentages resolve against the parent block.
#[derive(Clone, Copy)]
pub(super) struct Unit {
    pub(super) node: usize,
    pub(super) inline: f32,
    pub(super) basis: f32,
    /// Block extent of the viewport for content with another writing mode.
    pub(super) fixed: Option<f32>,
}

pub(super) fn too_small() -> Error {
    Error::limit("Unbreakable content exceeds page height")
}

impl FlowBuilder<'_> {
    /// Block extent of an empty page inside the open blocks.
    pub(super) fn flow_room(&self) -> f32 {
        self.block_capacity() - self.open_bottom_inset()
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
        Ok(y <= 0. || self.margin + y + height <= self.margin + room)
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

    fn root_frame(&self, unit: Unit) -> (FlowFrame, Root) {
        let vertical = self.writing_mode.is_vertical();
        let mut st = self.source.style(unit.node).clone();
        for (padding, percent) in st.padding.iter_mut().zip(st.padding_pct) {
            if let Some(p) = percent {
                *padding = unit.basis * p / 100.;
            }
        }
        st.padding_pct = [None; 4];
        let sides = if vertical { [1, 3] } else { [0, 2] };
        let insets: f32 = sides
            .into_iter()
            .map(|i| st.padding[i].max(0.) + border_width(st.borders[i]))
            .sum();
        let declared = match if vertical { st.width } else { st.height } {
            CssLength::Px(v) => Some(v.max(0.) + insets),
            CssLength::Percent(p) => Some(self.flow_room() * p / 100. + insets),
            CssLength::Auto => None,
        }
        .filter(|_| st.float_side != FloatSide::None);
        (st.width, st.height) = (CssLength::Auto, CssLength::Auto);
        if st.display == CssDisplay::Table {
            // Columns fill the assigned width instead of shrinking again.
            let content = unit.inline - table::sizing::table_frame(&st, vertical);
            let inline = if vertical {
                &mut st.height
            } else {
                &mut st.width
            };
            *inline = CssLength::Px(content.max(0.));
        }
        (st.max_width, st.max_height) = (CssLength::Auto, CssLength::Auto);
        st.margin = [0.; 4];
        st.margin_pct = [0.; 4];
        st.margin_auto = [false; 4];
        st.float_side = FloatSide::None;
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
            },
        )
    }

    /// Lay out the next page of a local context in `budget`, leaving `bottom`
    /// free below its last page. `None` reports content which cannot start in
    /// the budget. The source cursor is not changed in either case.
    pub(super) fn flow_fragment(
        &self,
        unit: Unit,
        source: Option<&Arc<FlowCheckpoint>>,
        budget: f32,
        bottom: f32,
        defer_tall_rows: bool,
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
            sub.float_depth = self.float_depth + 1;
            sub.float_budget = self.float_budget.saturating_sub(self.live_float_count());
            sub.streaming = true;
            sub.stream_started = true;
            sub.allow_breaks = self.allow_breaks;
            sub.defer_tall_rows = self.defer_tall_rows || defer_tall_rows;
            if let Some(source) = source {
                let assets = sub.page_images.take();
                sub.restore_checkpoint(FlowCheckpoint::clone(source));
                sub.page_images = assets;
            } else {
                let (frame, root) = self.root_frame(unit);
                sub.root = Some(root);
                sub.frames.push(frame);
            }
            let page = match sub.advance_page(control) {
                Ok(page) => page,
                Err(_) if sub.unfit => return Ok(None),
                Err(error) => return Err(error),
            };
            let finished = sub.final_emitted;
            let [block, inline] = sub.page_extent;
            let slice = Slice {
                finished,
                cursor: Arc::new(sub.checkpoint()),
                fragment: page.map(|layout| Fragment {
                    layout,
                    block,
                    inline,
                }),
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
                self.cursor_block = self.flow_room();
                self.advance_floats(control)?;
                return Ok(false);
            }
            let end = self.frames.last().map_or(0., |frame| frame.pad_b);
            self.cursor_block = self.cursor_block.max(remaining - end);
        }
        Ok(true)
    }

    /// Account for the page being sealed, before its cursor is reset.
    pub(super) fn measure_page(&mut self, partial: bool) -> [f32; 2] {
        let mut block = self.cursor_block;
        if partial && self.root.is_some() && self.allow_breaks {
            block = block.max(self.block_capacity());
        }
        let page = self.pages[self.current_page_index()];
        for b in &self.boxes[page.box_start..] {
            let end = match self.writing_mode {
                WritingMode::HorizontalTb => b.y + b.height - self.margin,
                WritingMode::VerticalRl => self.page_w - self.margin - b.x,
                WritingMode::VerticalLr => b.x + b.width - self.margin,
            };
            block = block.max(end);
        }
        if partial {
            let used = self.block_capacity() - self.frames.first().map_or(0., |f| f.pad_b);
            if let Some(root) = &mut self.root {
                root.consumed += used;
            }
        }
        [block, self.used_inline]
    }

    /// Copy a fragment to logical coordinates of this page.
    pub(super) fn paste(&mut self, fragment: Fragment, node: usize, x: f32, y: f32) {
        let layout = &fragment.layout;
        let (dx, dy) = match self.writing_mode {
            WritingMode::HorizontalTb => (self.margin + x, self.margin + y),
            WritingMode::VerticalRl => (
                self.page_w - self.margin - y - layout.width,
                self.margin + x,
            ),
            WritingMode::VerticalLr => (self.margin + y, self.margin + x),
        };
        self.note_inline(x + fragment.inline);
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
            batch_before: None,
            batch_held: false,
            pending: 0.,
        }
    }
}
