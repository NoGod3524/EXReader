// SPDX-License-Identifier: MIT

//! Pictures in block flow. An image interrupts the surrounding text, even
//! inside a sentence, and scales uniformly to its declared and available size.

use exreader_core::error::{Control, Result};

use super::{
    BOX_IMAGE_PLACEHOLDER, BlockKind, BoxKind, FlowBuilder, LayoutBlock, LayoutBox, OpenBlockBox,
    border_width,
};
use crate::css::{ComputedStyle, CssLength, FloatSide, TextAlign};
use crate::text::WritingMode;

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

impl ImageSize {
    pub(super) fn physical(self, vertical: bool) -> (f32, f32) {
        if vertical {
            (self.block, self.inline)
        } else {
            (self.inline, self.block)
        }
    }
}

impl FlowBuilder<'_> {
    /// Declared width and height bound the picture without distorting it.
    /// Percentages refer to `width` and the page `room`. `fit` is the block
    /// extent into which it may shrink, never grow.
    pub(super) fn image_size(
        &self,
        node: usize,
        style: &ComputedStyle,
        vertical: bool,
        width: f32,
        room: f32,
        fit: f32,
    ) -> ImageSize {
        let asset = self.resolve_image_for_node(node);
        let (mut inline, mut block) = asset
            .as_ref()
            .map_or(PLACEHOLDER, |(_, d)| (d.width as f32, d.height as f32));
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
            CssLength::Percent(p) => Some(basis * p / 100.),
            CssLength::Auto => None,
        };
        let scale = match (used(limits[0].0, width), used(limits[0].1, room)) {
            (Some(w), Some(h)) => (w / inline).min(h / block),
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
        ImageSize {
            inline,
            block,
            resource: asset.as_ref().map(|(id, _)| *id),
            placeholder: asset.is_none(),
        }
    }

    pub(super) fn layout_block_image(
        &mut self,
        node: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let vertical = self.writing_mode.is_vertical();
        if vertical && st.float_side != FloatSide::None {
            return self.vertical_float_image(node, avail_x, avail_w, st, control);
        }
        // Block start, inline end, block end and inline start.
        let sides = match self.writing_mode {
            WritingMode::HorizontalTb => [0, 1, 2, 3],
            WritingMode::VerticalRl => [1, 2, 3, 0],
            WritingMode::VerticalLr => [3, 2, 1, 0],
        };
        let margin = sides.map(|i| st.margin[i].max(0.));
        let inset = sides.map(|i| st.padding[i].max(0.) + border_width(st.borders[i]));
        let around = margin[1] + margin[3] + inset[1] + inset[3];
        let mut x = avail_x + margin[3] + inset[3];
        let mut width = (avail_w - around).max(1.);

        self.cursor_block += margin[0];
        if self.block_needs_break(st.display, 0., inset[0] + inset[2]) {
            self.advance_floats(control)?;
            self.open_page_at(node);
        }
        if !self.floats.is_empty() {
            let cap = self.block_capacity();
            let size = self.image_size(node, st, vertical, width, cap, cap);
            let (left, room) = self.corridor(
                avail_x,
                avail_w,
                size.block + inset[0] + inset[2],
                (size.inline + around).min(avail_w),
            );
            x = left + margin[3] + inset[3];
            width = (room - around).max(1.);
        }
        let boxed = (inset[2] > 0. && self.paginated_epub())
            || st.background != 0
            || st.borders.iter().any(|b| border_width(*b) > 0.);
        if boxed {
            self.open_blocks.push(OpenBlockBox {
                node,
                inline_start: x - inset[3],
                inline_size: width + inset[1] + inset[3],
                start_pos: self.cursor_block,
                first_page: true,
                box_insert_at: self.boxes.len(),
                st: st.clone(),
            });
        }
        self.cursor_block += inset[0];
        let room = (self.block_capacity() - self.open_bottom_inset()).max(1.);
        let left = room - self.cursor_block;
        // A leading margin must not push an otherwise empty cover to a new
        // page. A picture following other content keeps its size and moves.
        let fit = if left > 0. && self.leads_page() {
            left
        } else {
            room
        };
        let size = self.image_size(node, st, vertical, width, room, fit);
        if size.block > 0. {
            if size.block > left + 0.01 && self.can_break_page() {
                self.advance_floats(control)?;
                self.open_page_at(node);
            }
            let free = (width - size.inline).max(0.);
            x += if st.margin_auto[sides[3]] {
                free / if st.margin_auto[sides[1]] { 2. } else { 1. }
            } else {
                match st.text_align {
                    TextAlign::Center => free / 2.,
                    TextAlign::Right => free,
                    _ => 0.,
                }
            };
            self.push_image(node, x, size);
            self.cursor_block += size.block;
        }
        self.cursor_block += inset[2];
        if boxed && let Some(ob) = self.open_blocks.pop() {
            self.finalize_open_block(&ob, true);
        }
        self.cursor_block += margin[2];
        if st.page_break_after && self.allow_breaks {
            self.request_block_break(node, control)?;
        }
        Ok(())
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

    fn push_image(&mut self, node: usize, inline: f32, size: ImageSize) {
        let vertical = self.writing_mode.is_vertical();
        let (x, y) = match self.writing_mode {
            WritingMode::HorizontalTb => (inline, self.cursor_block),
            WritingMode::VerticalRl => (self.content_w - self.cursor_block - size.block, inline),
            WritingMode::VerticalLr => (self.cursor_block, inline),
        };
        let (width, height) = size.physical(vertical);
        let start = self.source.start(node).unwrap_or(self.last_offset);
        let end = self.source.end(node).unwrap_or(start);
        self.push_box(LayoutBox {
            kind: BoxKind::Image,
            node,
            page: self.page,
            resource: size.resource.unwrap_or(0),
            start,
            end,
            x: self.margin + x,
            y: self.margin + y,
            width,
            height,
            border_width: if size.placeholder { 1. } else { 0. },
            background: if size.placeholder { 0xeeee_eeff } else { 0 },
            border_color: if size.placeholder { 0x8888_88ff } else { 0 },
            flags: u32::from(size.placeholder) * BOX_IMAGE_PLACEHOLDER,
        });
        if std::mem::take(&mut self.chapter_started) {
            self.blocks.push(LayoutBlock {
                kind: BlockKind::Body,
                node,
                start,
                end,
                page: self.page,
                line_start: self.lines.len(),
                line_count: 0,
                chapter_index: self.cur_chapter,
                starts_chapter: true,
            });
        }
    }
}
