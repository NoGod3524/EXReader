// SPDX-License-Identifier: MIT

//! Float margin boxes and available inline space in a formatting context.
use super::table::sizing::{measure_inline_atoms_intrinsic, measure_node_intrinsic};
use super::*;

impl FlowBuilder<'_> {
    fn space_at(&self, y: f32, height: f32, x: f32, width: f32) -> (f32, f32, Option<f32>) {
        let (mut left, mut right) = (x, x + width);
        let mut next: Option<f32> = None;
        for f in &self.floats {
            if f.end_pos <= y + 0.01 || f.start_pos >= y + height - 0.01 {
                continue;
            }
            match f.side {
                FloatSide::Left => left = left.max(f.edge),
                FloatSide::Right => right = right.min(f.edge),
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
            if space >= minimum.min(width) || next.is_none() {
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

    pub(super) fn vertical_float_image(
        &mut self,
        node: usize,
        origin: f32,
        available: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let cap = self.block_capacity();
        let inline = available.min(self.content_h);
        let size = self.image_size(node, st, true, inline, cap, cap);
        let (w, h) = size.physical(true);
        let (res, placeholder) = (size.resource, size.placeholder);
        let rl = self.writing_mode == WritingMode::VerticalRl;
        let [mt, mr, mb, ml] = st.margin.map(|v| v.max(0.0));
        let extent = w + ml + mr;
        let mut pos = self.cursor_block;
        let start = loop {
            if pos + extent > cap + 0.01 && self.has_page_content() && self.allow_breaks {
                self.advance_floats(control)?;
                pos = 0.0;
            }
            let (left, room, next) = self.space_at(pos, extent, origin, inline);
            if let Some(end) = next
                && room + 0.01 < h + mt + mb
            {
                pos = end;
                continue;
            }
            break if st.float_side == FloatSide::Left {
                left + mt
            } else {
                left + room - mb - h
            };
        };
        if self.live_float_count() >= self.float_budget {
            return Err(Error::limit("Layout exceeds 128 floating cursors"));
        }
        self.open_page_at(node);
        self.push_box(LayoutBox {
            kind: BoxKind::Image,
            node,
            page: self.page,
            resource: res.unwrap_or(0),
            start: self.source.start(node).unwrap_or(self.last_offset),
            end: self.source.end(node).unwrap_or(self.last_offset),
            x: self.margin + if rl { cap - pos - mr - w } else { pos + ml },
            y: self.margin + start,
            width: w,
            height: h,
            border_width: 0.0,
            background: 0,
            border_color: 0,
            flags: u32::from(placeholder) * BOX_IMAGE_PLACEHOLDER,
        });
        self.floats.push(FloatRect {
            side: st.float_side,
            edge: if st.float_side == FloatSide::Left {
                start + h + mb
            } else {
                start - mt
            },
            start_pos: pos,
            end_pos: pos + extent,
        });
        self.float_peak = self.float_peak.max(self.floats.len());
        self.take_source_error()
    }

    pub(super) fn layout_float(
        &mut self,
        node: usize,
        avail_x: f32,
        avail_w: f32,
        style: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if self.float_depth >= 8 {
            return Err(Error::limit("Float nesting exceeds 8 levels"));
        }
        self.prune_floats();
        let live = self.live_float_count();
        if live >= self.float_budget {
            return Err(Error::limit("Layout exceeds 128 floating cursors"));
        }
        let mut st = style.clone();
        let length = |v| match v {
            CssLength::Px(px) => Some(px.max(0.0)),
            CssLength::Percent(p) => Some((avail_w * p / 100.0).max(0.0)),
            CssLength::Auto => None,
        };
        for (padding, value) in st.padding.iter_mut().zip(st.padding_pct) {
            if let Some(p) = value {
                *padding = avail_w * p / 100.0;
            }
        }
        let [mt, mr, mb, ml] = st.margin.map(|v| v.max(0.0));
        let pads = std::array::from_fn::<_, 4, _>(|i| {
            st.padding[i].max(0.0) + border_width(st.borders[i])
        });
        let [pt, pr, pb, pl] = pads;
        let extras = ml + pl + pr + mr;
        let max_w = (avail_w - extras)
            .max(1.0)
            .min(length(st.max_width).unwrap_or(avail_w));
        let image = self.source.kind(node) == NodeKind::Image;
        let mut width = length(st.width).map(|w| w.min(max_w));
        let mut height = match st.height {
            CssLength::Px(v) => v,
            CssLength::Percent(p) => self.block_capacity() * p / 100.0,
            CssLength::Auto => 0.0,
        };
        let mut image_data = None;
        if image {
            if let Some(w) = width {
                st.width = CssLength::Px(w);
            }
            st.max_width = CssLength::Auto;
            let room = (self.block_capacity() - mt - pt - pb - mb).max(1.0);
            let size = self.image_size(node, &st, false, max_w, room, room);
            width = Some(size.inline);
            height = size.block;
            image_data = Some((size.resource, size.placeholder));
        }
        let (min_width, max_width) = if let Some(w) = width {
            (w, w)
        } else {
            let (min, max) = measure_node_intrinsic(self, node, false, control)?;
            let inset = if matches!(
                st.display,
                CssDisplay::Block | CssDisplay::ListItem | CssDisplay::InlineBlock
            ) {
                ml + mr
                    + style.padding[1]
                    + style.padding[3]
                    + border_width(st.borders[1])
                    + border_width(st.borders[3])
            } else {
                0.0
            };
            (
                (min - inset).max(1.0).min(max_w),
                (max - inset).max(1.0).min(max_w),
            )
        };
        let required_height = (height + mt + pt + pb + mb).max(1.0);
        let mut y = self
            .floats
            .iter()
            .fold(self.cursor_block, |pos, f| pos.max(f.start_pos));
        let (x, w) = loop {
            if y + required_height.min(self.block_capacity()) > self.block_capacity() + 0.01
                && y > 0.0
                && self.allow_breaks
                && self.has_page_content()
            {
                self.advance_floats(control)?;
                y = 0.0;
            }
            let (left, space, next) = self.space_at(y, required_height, avail_x, avail_w);
            if let Some(end) = next
                && space + 0.01 < min_width + extras
            {
                if !image
                    && self.allow_breaks
                    && end >= self.block_capacity() - 0.01
                    && !self.pending_floats.is_empty()
                {
                    y = self.block_capacity();
                    break (avail_x, max_width);
                }
                y = end;
                continue;
            }
            let w = (space - extras).max(min_width).min(max_width);
            break (
                if style.float_side == FloatSide::Right {
                    left + space - w - extras
                } else {
                    left
                },
                w,
            );
        };
        let saved_cursor = self.cursor_block;
        let saved_page = self.page;
        let box_x = x + ml;
        let box_y = y + mt;
        let outer_w = w + pl + pr;
        if let Some((res, placeholder)) = image_data {
            self.open_page_at(node);
            let ob = OpenBlockBox {
                node,
                inline_start: box_x,
                inline_size: outer_w,
                start_pos: box_y,
                first_page: true,
                box_insert_at: self.boxes.len(),
                st: st.clone(),
            };
            if st.background != 0 || st.borders.iter().any(|b| border_width(*b) > 0.0) {
                self.cursor_block = box_y + pt + height + pb;
                self.finalize_open_block(&ob, true);
            }
            self.push_box(LayoutBox {
                kind: BoxKind::Image,
                node,
                page: self.page,
                resource: res.unwrap_or(0),
                start: self.source.start(node).unwrap_or(self.last_offset),
                end: self.source.end(node).unwrap_or(self.last_offset),
                x: self.margin + box_x + pl,
                y: self.margin + box_y + pt,
                width: w,
                height,
                border_width: 0.0,
                background: if placeholder { 0xeeee_eeff } else { 0 },
                border_color: if placeholder { 0x9999_99ff } else { 0 },
                flags: u32::from(placeholder) * BOX_IMAGE_PLACEHOLDER,
            });
        } else {
            if self.allow_breaks {
                let edge = if style.float_side == FloatSide::Left {
                    x + w + extras
                } else {
                    x
                };
                let flow = PendingFloat {
                    node,
                    side: style.float_side,
                    edge,
                    x: box_x,
                    width: outer_w,
                    containing_x: avail_x,
                    containing_width: avail_w,
                    remaining: height + pt + pb,
                    checkpoint: None,
                    finished: false,
                };
                if y >= self.block_capacity() - 0.01 && !self.pending_floats.is_empty() {
                    self.pending_floats.push(flow);
                    return Ok(());
                }
                return self.float_fragment(flow, y, control);
            }
            // The parent already resolved max-width against the containing
            // block, not the smaller width assigned to the float.
            st.width = CssLength::Px(w);
            st.max_width = CssLength::Auto;
            st.float_side = FloatSide::None;
            st.clear_side = ClearSide::None;
            st.margin = [0.0; 4];
            let outer = std::mem::take(&mut self.floats);
            let budget = self.float_budget;
            self.float_budget = budget.saturating_sub(outer.len() + 1);
            self.float_depth += 1;
            self.cursor_block = box_y;
            let result = self.layout_in_flow(node, box_x, outer_w, &st, control);
            let end = self
                .floats
                .iter()
                .fold(self.cursor_block, |pos, f| pos.max(f.end_pos));
            height = (end - box_y - pt - pb).max(height).max(0.0);
            self.float_depth -= 1;
            self.float_budget = budget;
            self.floats = outer;
            result?;
        }
        if self.page == saved_page {
            self.cursor_block = saved_cursor;
            self.floats.push(FloatRect {
                side: style.float_side,
                start_pos: y,
                end_pos: y + (mt + pt + height + pb + mb).max(1.0),
                edge: if style.float_side == FloatSide::Left {
                    x + w + extras
                } else {
                    x
                },
            });
            self.float_peak = self.float_peak.max(self.floats.len());
        }
        self.take_source_error()
    }
}

// A floating block has its own page cursor. Keeping only the unfinished
// flow lets a pager seek or roll back without retaining the previous pages.
#[derive(Clone)]
pub(super) struct PendingFloat {
    node: usize,
    side: FloatSide,
    edge: f32,
    x: f32,
    width: f32,
    containing_x: f32,
    containing_width: f32,
    remaining: f32,
    pub(super) checkpoint: Option<Arc<FlowCheckpoint>>,
    finished: bool,
}

impl PendingFloat {
    fn nested_count(&self) -> usize {
        self.checkpoint.as_ref().map_or(0, |cp| {
            cp.pending_floats.iter().map(|f| 1 + f.nested_count()).sum()
        })
    }

    pub(super) fn bytes(&self) -> usize {
        self.checkpoint
            .as_deref()
            .map_or(0, FlowBuilder::checkpoint_memory)
    }
}

impl FlowBuilder<'_> {
    fn live_float_count(&self) -> usize {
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
        let pending = std::mem::take(&mut self.pending_floats);
        self.new_page();
        for mut f in pending {
            let st = self.source.style(f.node);
            let (ml, mr) = (st.margin[3].max(0.0), st.margin[1].max(0.0));
            let (left, space, next) = self.space_at(
                0.0,
                self.block_capacity(),
                f.containing_x,
                f.containing_width,
            );
            if next.is_some() && space + 0.01 < f.width + ml + mr {
                self.pending_floats.push(f);
                continue;
            }
            if f.side == FloatSide::Left {
                f.x = left + ml;
                f.edge = f.x + f.width + mr;
            } else {
                f.x = left + space - f.width - mr;
                f.edge = f.x - ml;
            }
            self.float_fragment(f, 0.0, control)?;
        }
        Ok(())
    }

    pub(super) fn wait_for_float(
        &self,
        clear: ClearSide,
        st: &ComputedStyle,
        x: f32,
        width: f32,
    ) -> bool {
        if self.pending_floats.is_empty() {
            return false;
        }
        if self.pending_floats.iter().any(|f| {
            matches!(
                (clear, f.side),
                (ClearSide::Both, _)
                    | (ClearSide::Left, FloatSide::Left)
                    | (ClearSide::Right, FloatSide::Right)
            )
        }) {
            return true;
        }
        if st.display != CssDisplay::Table {
            return false;
        }
        let need = match st.width {
            CssLength::Px(v) => v,
            CssLength::Percent(p) => width * p / 100.0,
            CssLength::Auto => return false,
        };
        let (_, space, next) =
            self.space_at(self.cursor_block, st.font_size * st.line_height, x, width);
        space + 0.01 < need.min(width)
            && next.is_some_and(|pos| pos >= self.block_capacity() - 0.01)
    }

    pub(super) fn clear_pending(
        &mut self,
        clear: ClearSide,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        while self.pending_floats.iter().any(|f| {
            matches!(
                (clear, f.side),
                (ClearSide::Both, _)
                    | (ClearSide::Left, FloatSide::Left)
                    | (ClearSide::Right, FloatSide::Right)
            )
        }) {
            self.advance_floats(control)?;
        }
        self.clear_floats(clear);
        Ok(())
    }

    fn float_fragment(
        &mut self,
        mut flow: PendingFloat,
        mut top: f32,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        let cap = self.block_capacity();
        let style = self.source.style(flow.node).clone();
        let first = flow.checkpoint.is_none() && !flow.finished;
        let mut y = if first {
            top + style.margin[0].max(0.0)
        } else {
            top
        };
        let mut used = flow.remaining.min((cap - y).max(0.0));
        let mut fragment = None;
        let mut translation = 0.;
        if !flow.finished {
            // Probe only one page. A short float is a single placement,
            // even if its first line would fit in the current page. Reuse
            // the probe directly unless a tall float needs a smaller slice.
            let mut probe =
                first && top > 0. && self.has_page_content() && self.live_float_count() == 0;
            loop {
                let origin = if probe { 0. } else { y };
                let mut config = self.config.clone();
                config.page.margin = 0.0;
                config.page.width = flow.width.max(1.0);
                config.page.height = cap;
                let mut sub = self.sub_builder(config, WritingMode::HorizontalTb);
                sub.float_depth = self.float_depth + 1;
                sub.float_budget = self
                    .float_budget
                    .saturating_sub(self.live_float_count() + 1);
                sub.streaming = true;
                sub.stream_started = true;
                sub.allow_breaks = true;
                if let Some(cp) = flow.checkpoint.take() {
                    let assets = sub.page_images.take();
                    sub.restore_checkpoint(Arc::unwrap_or_clone(cp));
                    sub.page_images = assets;
                } else {
                    let mut st = style.clone();
                    st.height = CssLength::Auto;
                    st.float_side = FloatSide::None;
                    st.clear_side = ClearSide::None;
                    st.width = CssLength::Auto;
                    st.max_width = CssLength::Auto;
                    st.margin = [0.0; 4];
                    st.background = 0;
                    st.page_break_before = false;
                    st.page_break_after = false;
                    for (pad, pct) in st.padding.iter_mut().zip(st.padding_pct) {
                        if let Some(p) = pct {
                            *pad = self.content_w * p / 100.0;
                        }
                    }
                    // The parent has already consumed the float margins and
                    // resolved padding. A break at its local top is a no-op.
                    st.margin_pct = [0.; 4];
                    st.padding_pct = [None; 4];
                    sub.fragment_top = origin;
                    sub.cursor_block = origin;
                    sub.frames.push(FlowFrame {
                        node: flow.node,
                        avail_x: 0.0,
                        avail_w: flow.width,
                        inner_x: 0.0,
                        inner_w: 0.0,
                        st,
                        phase: FramePhase::Enter,
                        start_page: 0,
                        start_pos: 0.0,
                        min_block_size: 0.0,
                        pad_b: 0.0,
                        mb: 0.0,
                        ml: 0.0,
                        mr: 0.0,
                        has_open_box: false,
                        title_seen: true,
                        inline_batch: Vec::new(),
                    });
                }
                let page = sub.advance_page(control)?;
                let extent = sub
                    .floats
                    .iter()
                    .fold(sub.cursor_block, |end, f| end.max(f.end_pos))
                    - origin;
                if probe {
                    let height = flow.remaining.max(extent);
                    let mt = style.margin[0].max(0.);
                    let mb = style.margin[2].max(0.);
                    if !sub.final_emitted || mt + height + mb > cap + 0.01 {
                        probe = false;
                        continue;
                    }
                    drop(sub);
                    if y + height + mb > cap {
                        self.advance_floats(control)?;
                        top = 0.;
                        y = mt;
                    }
                    translation = y;
                    flow.finished = true;
                    used = height;
                } else {
                    flow.finished = sub.final_emitted;
                    if flow.finished {
                        used = used.max(extent);
                    } else {
                        used = cap - y;
                        flow.checkpoint = Some(Arc::new(sub.checkpoint()));
                    }
                }
                fragment = page;
                break;
            }
        }
        flow.remaining = (flow.remaining - used).max(0.0);
        if flow.remaining > 0.01 {
            let bottom = style.padding[2].max(0.0) + border_width(style.borders[2]);
            if bottom >= cap - 0.01 {
                return Err(Error::limit("Float insets leave no usable page height"));
            }
            flow.remaining += bottom;
        }
        let more = !flow.finished || flow.remaining > 0.01;
        let end = (y + used).min(cap);
        // A nested table can start before its first glyph. A continuation
        // consisting only of a declared height still owns the float's range.
        // The local pager shares the document, so clip its final end to the
        // float before merging it with the main flow.
        if let (Some(start), Some(limit)) =
            (self.source.start(flow.node), self.source.end(flow.node))
        {
            let fragment_page = fragment.as_ref().and_then(|layout| layout.pages.first());
            let lo = fragment_page.map_or(start, |p| p.start.max(start));
            let hi = fragment_page.map_or(limit, |p| p.end.min(limit));
            let pi = self.current_page_index();
            self.open_page(lo);
            let page = &mut self.pages[pi];
            page.start = page.start.min(lo);
            page.end = page.end.max(hi);
        }
        if (style.background != 0 || style.borders.iter().any(|b| border_width(*b) > 0.0))
            && end > y
        {
            let saved = self.cursor_block;
            self.cursor_block = end;
            self.finalize_open_block(
                &OpenBlockBox {
                    node: flow.node,
                    inline_start: flow.x,
                    inline_size: flow.width,
                    start_pos: y,
                    first_page: first || can_use_compact_border(style.borders).is_some(),
                    box_insert_at: self.boxes.len(),
                    st: style.clone(),
                },
                !more || can_use_compact_border(style.borders).is_some(),
            );
            self.cursor_block = saved;
        }
        if let Some(mut layout) = fragment {
            layout
                .boxes
                .retain(|b| b.node != flow.node || b.kind != BoxKind::Block);
            self.append_fragment(layout, flow.x, translation);
        }
        self.floats.push(FloatRect {
            side: flow.side,
            edge: flow.edge,
            start_pos: top,
            end_pos: if more {
                cap
            } else {
                (end + style.margin[2].max(0.0)).max(top + 1.0)
            },
        });
        self.float_peak = self.float_peak.max(self.floats.len());
        if more {
            if flow.remaining > 1_000_000.0 {
                return Err(Error::limit("Floating block exceeds layout extent"));
            }
            self.pending_floats.push(flow);
        }
        Ok(())
    }

    pub(super) fn append_fragment(&mut self, layout: Layout, x: f32, y: f32) {
        let (dx, dy) = (self.margin + x, self.margin + y);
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
