// SPDX-License-Identifier: MIT

//! Local writing modes use a separate fragmentainer, retaining their own
//! line and table cursors when the outer page advances.

use super::*;

#[derive(Clone)]
pub(super) struct Local {
    node: usize,
    width: f32,
    height: f32,
    pub(super) checkpoint: Arc<FlowCheckpoint>,
}

impl Local {
    pub(super) fn bytes(&self) -> usize {
        FlowBuilder::checkpoint_memory(&self.checkpoint)
    }
}

impl FlowBuilder<'_> {
    pub(super) fn local_mode(&self, node: usize, style: &ComputedStyle) -> bool {
        self.allow_breaks
            && self.float_depth == 0
            && self.writing_mode != style.writing_mode
            && matches!(style.display, CssDisplay::Block | CssDisplay::ListItem)
            && !matches!(
                self.source.kind(node),
                NodeKind::Document | NodeKind::Chapter | NodeKind::Image
            )
            && self
                .source
                .name(node)
                .as_deref()
                .is_none_or(|name| !matches!(local_name(name), "html" | "body"))
    }

    pub(super) fn local_block(
        &mut self,
        node: usize,
        origin: f32,
        available: f32,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if self.context_depth >= 8 {
            return Err(Error::limit("Writing-mode context nesting limit exceeded"));
        }
        let st = self.source.style(node).clone();
        let outer = self.writing_mode;
        let vertical = outer.is_vertical();
        let inner = st.writing_mode;
        let [mt, mr, mb, ml] = st.margin.map(|v| v.max(0.));
        let [pt, pr, pb, pl] =
            std::array::from_fn(|i| st.padding[i].max(0.) + border_width(st.borders[i]));
        let fit = |len: CssLength, base: f32, extras: f32| {
            let max = (base - extras).max(1.);
            match len {
                CssLength::Px(v) => v,
                CssLength::Percent(p) => base * p / 100.,
                CssLength::Auto => max,
            }
            .clamp(1., max)
        };
        let max_w = if vertical { self.content_w } else { available };
        let max_h = if vertical {
            available.min(self.content_h)
        } else {
            self.content_h
        };
        let mut width = fit(st.width, max_w, pl + pr + ml + mr);
        let mut height = fit(st.height, max_h, pt + pb + mt + mb);
        let mut cp = None;
        if let Some(local) = self.local_resume.take() {
            debug_assert_eq!(local.node, node);
            width = local.width;
            height = local.height;
            cp = Some(local.checkpoint);
        }
        let block = if vertical {
            width + pl + pr + ml + mr
        } else {
            height + pt + pb + mt + mb
        };
        if self.cursor_block + block > self.block_capacity() + 0.01 && self.has_page_content() {
            self.advance_floats(control)?;
        }
        let mut config = self.config.clone();
        config.page.width = width;
        config.page.height = height;
        config.page.margin = 0.;
        loop {
            let mut sub = self.sub_builder(config.clone(), inner);
            sub.streaming = true;
            sub.stream_started = true;
            sub.allow_breaks = true;
            if let Some(cp) = cp.take() {
                let images = sub.page_images.take();
                sub.restore_checkpoint(Arc::unwrap_or_clone(cp));
                sub.page_images = images;
            } else {
                let mut wrapper = st.clone();
                wrapper.page_break_before = false;
                wrapper.page_break_after = false;
                wrapper.width = CssLength::Auto;
                wrapper.height = CssLength::Auto;
                wrapper.margin = [0.; 4];
                wrapper.padding = [0.; 4];
                wrapper.borders = [BorderSide::default(); 4];
                wrapper.background = 0;
                sub.frames.push(FlowFrame {
                    node,
                    avail_x: 0.,
                    avail_w: if inner.is_vertical() { height } else { width },
                    inner_x: 0.,
                    inner_w: 0.,
                    st: wrapper,
                    phase: FramePhase::Enter,
                    start_page: 0,
                    start_pos: 0.,
                    min_block_size: 0.,
                    pad_b: 0.,
                    mb: 0.,
                    ml: 0.,
                    mr: 0.,
                    has_open_box: false,
                    title_seen: true,
                    inline_batch: Vec::new(),
                });
            }
            check_cancelled(control)?;
            let Some(fragment) = sub.advance_page(control)? else {
                break;
            };
            let next = (!sub.final_emitted).then(|| Arc::new(sub.checkpoint()));
            drop(sub);
            let x = if vertical {
                if outer == WritingMode::VerticalRl {
                    self.content_w - self.cursor_block - block + ml
                } else {
                    self.cursor_block + ml
                }
            } else {
                origin + ml
            };
            let y = if vertical {
                origin + mt
            } else {
                self.cursor_block + mt
            };
            let box_start = self.boxes.len();
            if st.background != 0 || st.borders.iter().any(|b| border_width(*b) > 0.) {
                let compact = can_use_compact_border(st.borders);
                let (bw, bc) = compact.unwrap_or_default();
                let start = self.source.start(node).unwrap_or(self.last_offset);
                let end = self.source.end(node).unwrap_or(start);
                self.push_box(LayoutBox {
                    node,
                    kind: BoxKind::Block,
                    page: self.page,
                    x: self.margin + x,
                    y: self.margin + y,
                    width: width + pl + pr,
                    height: height + pt + pb,
                    start,
                    end,
                    background: st.background,
                    border_width: bw,
                    border_color: bc,
                    flags: 0,
                    resource: 0,
                });
                if compact.is_none() {
                    self.emit_rect_borders(
                        node,
                        self.page,
                        start,
                        end,
                        self.margin + x,
                        self.margin + y,
                        width + pl + pr,
                        height + pt + pb,
                        st.borders,
                    );
                }
            }
            self.append_fragment(fragment, x + pl, y + pt);
            // Restrict a split wrapper to the source visible in this
            // fragment, just as sealing a streamed page does.
            let page = self.pages[self.current_page_index()];
            let end = if next.is_some() {
                page.end
            } else {
                self.source.end(node).unwrap_or(page.end).max(page.end)
            };
            for rect in &mut self.boxes[box_start..] {
                rect.start = rect.start.clamp(page.start, end);
                rect.end = rect.end.clamp(rect.start, end);
            }
            self.cursor_block += block;
            let Some(checkpoint) = next else {
                break;
            };
            if self.streaming {
                self.local_resume = Some(Local {
                    node,
                    width,
                    height,
                    checkpoint,
                });
                self.advance_floats(control)?;
                return Ok(());
            }
            cp = Some(checkpoint);
            self.advance_floats(control)?;
        }
        if st.page_break_after && self.has_page_content() {
            self.advance_floats(control)?;
        }
        Ok(())
    }
}
