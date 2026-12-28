// SPDX-License-Identifier: MIT

//! Pictures in block flow. An image interrupts the surrounding text, even
//! inside a sentence, and scales uniformly to its declared and available size.

use exreader_core::error::{Control, Result};

use super::{
    BOX_IMAGE_PLACEHOLDER, BoxKind, Dimensions, FlowBuilder, LayoutBox, OpenBlockBox, border_width,
    has_box_decoration,
};
use crate::css::{ComputedStyle, CssLength, TextAlign, share};

/// Extent of a missing or undecodable picture.
const PLACEHOLDER: (f32, f32) = (160., 80.);

/// Used size along the line and across it.
#[derive(Clone, Copy)]
pub(super) struct ImageSize {
    pub inline: f32,
    pub block: f32,
    pub resource: Option<usize>,
    pub placeholder: bool,
}

/// A picture in a formatting context of its own.
pub(super) struct UnitImage {
    pub size: ImageSize,
    /// Border box of the context.
    pub width: f32,
    /// Inline offset of the picture in its content box.
    pub shift: f32,
}

impl ImageSize {
    pub(super) fn physical(self, vertical: bool) -> (f32, f32) {
        if vertical {
            (self.block, self.inline)
        } else {
            (self.inline, self.block)
        }
    }

    /// Declared width and height bound the picture without distorting it.
    /// Percentages refer to `width` and the page `room`. `fit` is the block
    /// extent into which it may shrink, never grow.
    fn for_asset(
        asset: Option<(usize, Option<Dimensions>)>,
        style: &ComputedStyle,
        vertical: bool,
        width: f32,
        room: f32,
        fit: f32,
    ) -> Self {
        let (mut inline, mut block) = asset
            .and_then(|(_, dimensions)| dimensions)
            .map_or(PLACEHOLDER, |d| (d.width as f32, d.height as f32));
        let mut limits = [
            (style.width, style.height),
            (style.max_width, style.max_height),
        ];
        if vertical {
            std::mem::swap(&mut inline, &mut block);
            for pair in &mut limits {
                std::mem::swap(&mut pair.0, &mut pair.1);
            }
        }
        let used = |length, basis: f32| match length {
            CssLength::Px(px) => Some(px),
            CssLength::Percent(p) => Some(share(p, basis)),
            CssLength::Auto => None,
        };
        let scale = match (used(limits[0].0, width), used(limits[0].1, room)) {
            (Some(w), Some(h)) => (w / inline).min(h / block),
            // A missing image has no intrinsic ratio. Never extrapolate a
            // print-sized placeholder from just one dimension.
            (Some(w), None) if asset.is_none() => (w / inline).min(1.),
            (None, Some(h)) if asset.is_none() => (h / block).min(1.),
            (Some(w), None) => w / inline,
            (None, Some(h)) => h / block,
            (None, None) => 1.,
        };
        inline *= scale;
        block *= scale;
        if inline > 0. && block > 0. {
            let mut shrink = (width / inline).min(fit / block).min(1.);
            if let Some(w) = used(limits[1].0, width) {
                shrink = shrink.min(w / inline);
            }
            if let Some(h) = used(limits[1].1, room) {
                shrink = shrink.min(h / block);
            }
            inline *= shrink;
            block *= shrink;
        } else {
            (inline, block) = (0., 0.);
        }
        Self {
            inline,
            block,
            resource: asset.map(|(id, _)| id),
            placeholder: asset.is_none_or(|(_, dimensions)| dimensions.is_none()),
        }
    }
}

impl FlowBuilder<'_> {
    pub(super) fn image_size(
        &self,
        node: usize,
        style: &ComputedStyle,
        vertical: bool,
        width: f32,
        room: f32,
        fit: f32,
    ) -> ImageSize {
        ImageSize::for_asset(
            self.resolve_image_for_node(node),
            style,
            vertical,
            width,
            room,
            fit,
        )
    }

    /// Open the box of a picture in normal flow. A picture taller than the
    /// rest of the page leaves the start of this box behind.
    pub(super) fn enter_block_image(
        &mut self,
        idx: usize,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let frame = &self.frames[idx];
        let (node, avail_x, avail_w) = (frame.node, frame.avail_x, frame.avail_w);
        let sides = super::floats::logical_sides(self.writing_mode);
        let inset = self.image_insets(st);
        if !self.floats.is_empty() {
            return self.image_beside(idx, st, control);
        }
        self.cursor_block += st.margin[sides[0]].max(0.);
        if self.block_needs_break(0., inset[0] + inset[2]) {
            return self.break_above_frame(idx, control);
        }
        let (x, width, boxed) = self.open_image_box(node, avail_x, avail_w, st);
        let frame = &mut self.frames[idx];
        (frame.inner_x, frame.inner_w) = (x, width);
        frame.pad_b = inset[2];
        frame.mb = st.margin[sides[2]].max(0.);
        frame.has_open_box = boxed;
        frame.phase = super::FramePhase::Image;
        self.stream_frame_image(idx, control)
    }

    pub(super) fn stream_frame_image(
        &mut self,
        idx: usize,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let frame = &self.frames[idx];
        let (node, x, width, st) = (frame.node, frame.inner_x, frame.inner_w, frame.st.clone());
        self.open_page_at(node);
        if self.place_block_image(node, x, width, &st) {
            self.frames[idx].phase = super::FramePhase::Exit;
            return Ok(());
        }
        self.advance_floats(control)
    }

    /// Place a picture in one rectangle beside the floats. Its box shrinks to
    /// the picture and aligns in the corridor as a whole.
    fn image_beside(
        &mut self,
        idx: usize,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let frame = &self.frames[idx];
        let (node, avail_x, avail_w) = (frame.node, frame.avail_x, frame.avail_w);
        let sides = super::floats::logical_sides(self.writing_mode);
        let margin = sides.map(|i| st.margin[i].max(0.));
        let inset = self.image_insets(st);
        let unit = self.unit_image(node, st, avail_w, margin, inset);
        let size = unit.size;
        let height = margin[0] + inset[0] + size.block + inset[2] + margin[2];
        let outer = unit.width + margin[1] + margin[3];
        let Some(left) = self.line_slot(avail_x, avail_w, height, outer)? else {
            return self.advance_floats(control);
        };
        let (_, corridor, _) = self.space_at(self.cursor_block, height, avail_x, avail_w);
        let free = (corridor - outer).max(0.);
        let (auto_start, auto_end) = (st.margin_auto[sides[3]], st.margin_auto[sides[1]]);
        let shift = if st.text_align == TextAlign::Right || (auto_start && !auto_end) {
            free
        } else if st.text_align == TextAlign::Center || (auto_start && auto_end) {
            free / 2.
        } else {
            0.
        };
        let x = left + shift + margin[3];
        self.open_page_at(node);
        let first = self.cursor_block;
        self.cursor_block = first + margin[0] + inset[0] + size.block + inset[2];
        if has_box_decoration(st) {
            let block = OpenBlockBox {
                node,
                inline_start: x,
                inline_size: unit.width,
                start_pos: first + margin[0],
                parent_inset: self.bottom_inset,
                box_insert_at: self.boxes.len(),
                st: st.clone(),
            };
            self.finalize_open_block(&block, true);
        }
        self.cursor_block = first + margin[0] + inset[0];
        self.push_image(node, x + inset[3] + unit.shift, size);
        self.cursor_block = first + height;
        self.note_inline(x - margin[3] + outer);
        self.pending_break_after |= st.page_break_after && self.allow_breaks;
        self.frames.remove(idx);
        Ok(())
    }

    /// Alignment of a picture in spare room of its own box.
    fn image_shift(&self, st: &ComputedStyle, free: f32) -> f32 {
        let sides = super::floats::logical_sides(self.writing_mode);
        if st.margin_auto[sides[3]] {
            return free / if st.margin_auto[sides[1]] { 2. } else { 1. };
        }
        match st.text_align {
            TextAlign::Center => free / 2.,
            TextAlign::Right => free,
            _ => 0.,
        }
    }

    /// Far edge of a picture in a box of undetermined width, which leaves its
    /// percentages without a basis.
    pub(super) fn image_extent(&self, node: usize, st: &ComputedStyle, width: f32) -> f32 {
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
        let room = self.flow_room().max(1.);
        let vertical = self.writing_mode.is_vertical();
        let size = self.image_size(node, &fixed, vertical, width, room, room);
        self.image_shift(st, width - size.inline) + size.inline
    }

    /// A picture which is laid out on its own, beside floats or as one. Its
    /// box first takes the declared width in `basis`, or the natural one
    /// after alignment, and the picture then fits that box.
    pub(super) fn unit_image(
        &self,
        node: usize,
        st: &ComputedStyle,
        basis: f32,
        margin: [f32; 4],
        inset: [f32; 4],
    ) -> UnitImage {
        let vertical = self.writing_mode.is_vertical();
        let room = self.flow_room().max(1.);
        let used = |length| match length {
            CssLength::Px(px) => Some(px),
            CssLength::Percent(p) => Some(share(p, basis)),
            CssLength::Auto => None,
        };
        let mut st = st.clone();
        let (declared, limit) = if vertical {
            (used(st.height), used(st.max_height))
        } else {
            (used(st.width), used(st.max_width))
        };
        let available = basis - margin[1] - margin[3];
        let insets = inset[1] + inset[3];
        let mut extent = declared
            .unwrap_or_else(|| self.image_extent(node, &st, available - inset[3] - inset[1]))
            + insets;
        if let Some(limit) = limit {
            extent = extent.min(limit + insets);
        }
        let outer = extent.min(available).max(1.);
        let width = (outer - inset[3] - inset[1]).max(1.);
        let (declared_slot, limit_slot) = if vertical {
            (&mut st.height, &mut st.max_height)
        } else {
            (&mut st.width, &mut st.max_width)
        };
        for slot in [declared_slot, limit_slot] {
            if *slot != CssLength::Auto {
                *slot = CssLength::Px(width);
            }
        }
        let size = self.image_size(node, &st, vertical, width, room, room);
        UnitImage {
            size,
            width: outer,
            shift: self.image_shift(&st, width - size.inline),
        }
    }

    fn image_insets(&self, st: &ComputedStyle) -> [f32; 4] {
        super::floats::logical_sides(self.writing_mode)
            .map(|i| st.padding[i].max(0.) + border_width(st.borders[i]))
    }

    fn open_image_box(
        &mut self,
        node: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
    ) -> (f32, f32, bool) {
        let margin = super::floats::logical_sides(self.writing_mode).map(|i| st.margin[i].max(0.));
        let inset = self.image_insets(st);
        let x = avail_x + margin[3] + inset[3];
        let width = (avail_w - margin[3] - margin[1] - inset[3] - inset[1]).max(1.);
        self.open_page_at(node);
        let boxed = has_box_decoration(st);
        if boxed {
            self.open_blocks.push(OpenBlockBox {
                node,
                inline_start: avail_x + margin[3],
                inline_size: width + inset[3] + inset[1],
                start_pos: self.cursor_block,
                parent_inset: self.bottom_inset,
                box_insert_at: self.boxes.len(),
                st: st.clone(),
            });
        }
        if self.allow_breaks {
            self.bottom_inset += inset[2];
        }
        self.cursor_block += inset[0];
        (x, width, boxed)
    }

    /// Place the picture itself, or return `false` to continue on a new page.
    fn place_block_image(
        &mut self,
        node: usize,
        mut x: f32,
        width: f32,
        st: &ComputedStyle,
    ) -> bool {
        let room = self.flow_room().max(1.);
        let left = self.flow_bottom() - self.cursor_block;
        // A leading margin must not push an otherwise empty cover to a new
        // page. A picture following other content keeps its size and moves.
        let leading = left > 0. && self.leads_page();
        let fit = if leading { left } else { room };
        let vertical = self.writing_mode.is_vertical();
        let can_break = self.can_break_page();
        let size = if can_break
            && !leading
            && self.cursor_block > self.margin
            && !self.pending_break_after
            && self.root.is_none()
            && self.context_depth == 0
            && self.floats.is_empty()
            && self.config.decode_image.is_none()
            && let Some(assets) = &self.page_images
            && let Some(doc) = self.source.image_document()
            && let Some(id) = self.image_resource_for_node(node)
        {
            let size_for = |dimensions| {
                ImageSize::for_asset(Some((id, dimensions)), st, vertical, width, room, fit)
            };
            let crosses_page = |dimensions| {
                let size = size_for(dimensions);
                size.block > 0. && size.block > left + 0.01
            };
            let dimensions = assets.measure_with_probe(doc, id, None, Some(&crosses_page));
            size_for(dimensions)
        } else {
            self.image_size(node, st, vertical, width, room, fit)
        };
        if size.block <= 0. {
            return true;
        }
        if size.block > left + 0.01 && can_break {
            return false;
        }
        x += self.image_shift(st, (width - size.inline).max(0.));
        self.push_image(node, x, size);
        self.cursor_block += size.block;
        true
    }

    // Neither text nor another picture precedes this one on the page.
    fn leads_page(&self) -> bool {
        self.pages[self.current_page_index()].line_count == 0
            && !self
                .boxes
                .iter()
                .rev()
                .take_while(|b| b.page == self.page)
                .any(|b| b.kind == BoxKind::Image)
    }

    pub(super) fn push_image(&mut self, node: usize, inline: f32, size: ImageSize) {
        // A block of another writing mode is as wide as its pictures.
        self.note_inline(inline + size.inline);
        let at = [inline, self.cursor_block];
        let [x, y, width, height] = self.physical(at, [size.inline, size.block]);
        let start = self.source.start(node).unwrap_or(self.last_offset);
        let end = self.source.end(node).unwrap_or(start);
        self.push_box(LayoutBox {
            kind: BoxKind::Image,
            node,
            page: self.page,
            resource: size.resource.unwrap_or(usize::MAX),
            start,
            end,
            x,
            y,
            width,
            height,
            border_width: if size.placeholder { 1. } else { 0. },
            background: if size.placeholder { 0xeeee_eeff } else { 0 },
            border_color: if size.placeholder { 0x8888_88ff } else { 0 },
            flags: u32::from(size.placeholder) * BOX_IMAGE_PLACEHOLDER,
        });
        if self.chapter_started {
            self.note_semantics(self.lines.len(), node, None);
        }
    }
}
