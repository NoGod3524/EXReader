// SPDX-License-Identifier: MIT

//! Blocks with another writing mode are laid out in a page of their own. Each
//! of its fragments is placed like one line of the surrounding flow, and the
//! context keeps its line and table cursors when the outer page advances.

use super::fragment::{Fragment, Root};
use super::*;

const MAX_CONTEXTS: usize = 8;

#[derive(Clone)]
pub(super) struct Local {
    pub(super) checkpoint: Arc<FlowCheckpoint>,
    finished: bool,
    /// Source offset behind the content read so far.
    read: usize,
    /// The fragment which did not fit the previous page.
    fragment: Option<Arc<Fragment>>,
}

/// Style of the root frame when the whole context is a float or a cell.
#[derive(Clone, Copy)]
pub(super) struct UnitStyle<'a> {
    pub(super) style: &'a ComputedStyle,
    /// The borders belong to a collapsed grid.
    pub(super) shared: bool,
}

impl Local {
    pub(super) fn bytes(&self) -> usize {
        FlowBuilder::checkpoint_memory(&self.checkpoint)
            + self
                .fragment
                .as_ref()
                .map_or(0, |fragment| fragment.layout.memory_size())
    }
}

/// Give every chapter the writing mode of its only visible block. An outer
/// declaration fixes the viewport and leaves inner changes to local contexts.
/// Returns the mode of the first chapter with content.
pub(super) fn resolve_viewport(source: &mut dyn FlowSource) -> WritingMode {
    let count = source.node_count();
    let mut visible = vec![false; count];
    for node in (0..count).rev() {
        let content = matches!(source.kind(node), NodeKind::Text | NodeKind::Image)
            && source.start(node).is_some()
            && !source.is_blank(node);
        visible[node] |= content;
        visible[node] &= source.style(node).display != CssDisplay::None;
        if visible[node]
            && let Some(parent) = source.parent(node)
        {
            visible[parent] = true;
        }
    }
    let mut viewport = None;
    for (_, root) in source.spine_chapters() {
        if !visible.get(root).is_some_and(|&v| v) {
            continue;
        }
        let mut chain = vec![root];
        let mut node = root;
        while !source.style(node).writing_mode_declared {
            let next = |at: &usize| source.next_sibling(*at);
            let mut shown = std::iter::successors(source.first_child(node), next)
                .filter(|&child| visible[child]);
            let (Some(only), None) = (shown.next(), shown.next()) else {
                break;
            };
            if source.style(only).display == CssDisplay::Inline
                || source.kind(only) == NodeKind::Image
            {
                break;
            }
            node = only;
            chain.push(node);
        }
        let mode = source.style(node).writing_mode;
        for node in chain {
            source.set_writing_mode(node, mode);
        }
        viewport.get_or_insert(mode);
    }
    viewport.unwrap_or(WritingMode::HorizontalTb)
}

impl FlowBuilder<'_> {
    pub(super) fn local_mode(&self, node: usize, style: &ComputedStyle) -> bool {
        self.writing_mode != style.writing_mode
            && style.display != CssDisplay::Inline
            && !matches!(self.source.kind(node), NodeKind::Text | NodeKind::Break)
    }

    /// The root of a float or cell has no margins, and `unit` can bring the
    /// lines of a collapsed grid as padding.
    fn context_style(&self, node: usize, unit: Option<UnitStyle<'_>>) -> ComputedStyle {
        let mut style = self.source.style(node).clone();
        if let Some(UnitStyle {
            style: unit,
            shared,
        }) = unit
        {
            style.margin = [0.; 4];
            style.margin_pct = [0.; 4];
            style.margin_auto = [false; 4];
            style.float_side = FloatSide::None;
            style.clear_side = ClearSide::None;
            if shared {
                style.padding = unit.padding;
                style.padding_pct = [None; 4];
                style.borders = [BorderSide::default(); 4];
            }
        }
        style
    }

    /// Inline extent which the pages of a context take from this flow.
    pub(super) fn measure_local(
        &self,
        node: usize,
        width: f32,
        unit: Option<UnitStyle<'_>>,
        control: Option<&Control<'_>>,
    ) -> Result<f32> {
        let style = self.context_style(node, unit);
        let across = style.writing_mode.is_vertical() != self.writing_mode.is_vertical();
        let (mut extent, mut resume) = (0_f32, None);
        loop {
            let local = self.next_local(node, &style, width, resume, control)?;
            let Some(fragment) = &local.fragment else {
                return Ok(extent);
            };
            let used = if across {
                fragment.block
            } else {
                fragment.inline
            };
            extent = extent.max(used);
            if local.finished {
                return Ok(extent);
            }
            resume = Some(local.checkpoint);
        }
    }

    /// Lay out the next page of a context, or its first one.
    fn next_local(
        &self,
        node: usize,
        style: &ComputedStyle,
        width: f32,
        resume: Option<Arc<FlowCheckpoint>>,
        control: Option<&Control<'_>>,
    ) -> Result<Local> {
        let mode = style.writing_mode;
        let across = mode.is_vertical() != self.writing_mode.is_vertical();
        let room = self.flow_room();
        let (inline, block) = if across { (room, width) } else { (width, room) };
        if self.context_depth >= MAX_CONTEXTS {
            return Err(Error::limit("Writing-mode context nesting limit exceeded"));
        }
        if inline < 1. || block < 1. {
            return Err(Error::limit("Invalid flow context extent"));
        }
        let mut config = self.config.clone();
        config.page.margin = 0.;
        (config.page.width, config.page.height) = if mode.is_vertical() {
            (block, inline)
        } else {
            (inline, block)
        };
        let mut sub = self.sub_builder(config, mode);
        sub.context_depth = self.context_depth + 1;
        sub.origin_x = 0.;
        sub.streaming = true;
        sub.stream_started = true;
        sub.allow_breaks = true;
        if let Some(cursor) = resume {
            let images = sub.page_images.take();
            sub.restore_checkpoint(Arc::unwrap_or_clone(cursor));
            sub.page_images = images;
        } else {
            sub.root = Some(Root::context());
            sub.frames
                .push(FlowFrame::new(node, 0., inline, style.clone()));
        }
        let fragment = sub.advance_page(control)?.map(|layout| {
            let extent = sub.page_extent;
            Arc::new(Fragment::new(layout, extent))
        });
        Ok(Local {
            finished: sub.final_emitted,
            read: if sub.final_emitted {
                self.source.end(node).unwrap_or(sub.last_offset)
            } else {
                sub.last_offset
            },
            checkpoint: Arc::new(sub.checkpoint()),
            fragment,
        })
    }

    /// Continue a block with another writing mode. Returns `false` if the page
    /// must advance first.
    pub(super) fn local_block(
        &mut self,
        idx: usize,
        control: Option<&Control<'_>>,
    ) -> Result<bool> {
        let frame = &self.frames[idx];
        let (node, x, width) = (frame.node, frame.avail_x, frame.avail_w);
        let root = self.root.filter(|_| idx == 0);
        let style = self.context_style(
            node,
            root.map(|root| UnitStyle {
                style: &frame.st,
                shared: root.shared,
            }),
        );
        let mut resume = self.local_resume.take();
        loop {
            check_cancelled(control)?;
            let mut local = match resume.take() {
                Some(local) if local.fragment.is_some() => local,
                Some(local) if local.finished => break,
                Some(local) => {
                    self.next_local(node, &style, width, Some(local.checkpoint), control)?
                }
                None => self.next_local(node, &style, width, None, control)?,
            };
            let Some(fragment) = local.fragment.take() else {
                break;
            };
            let across =
                fragment.layout.writing_mode.is_vertical() != self.writing_mode.is_vertical();
            let (height, minimum) = if across {
                (fragment.inline, fragment.block)
            } else {
                (fragment.block, fragment.inline)
            };
            let Some(slot) = self.line_slot(x, width, height, minimum)? else {
                local.fragment = Some(fragment);
                self.local_resume = Some(local);
                self.advance_floats(control)?;
                return Ok(false);
            };
            let at = [slot, self.cursor_block];
            self.paste(Arc::unwrap_or_clone(fragment), node, at, 0., true);
            self.cursor_block += height;
            self.last_offset = self.last_offset.max(local.read);
            resume = Some(local);
        }
        self.pending_break_after |= style.page_break_after && self.allow_breaks;
        Ok(true)
    }

    /// Move down to a corridor beside the floats. `None` asks for a new page.
    pub(super) fn line_slot(
        &mut self,
        x: f32,
        width: f32,
        height: f32,
        minimum: f32,
    ) -> Result<Option<f32>> {
        loop {
            self.prune_floats();
            if !self.page_fits(self.cursor_block, height)? {
                return Ok(None);
            }
            let (left, room, next) = self.space_at(self.cursor_block, height, x, width);
            match next {
                Some(end) if room + 0.001 < minimum.min(width) => self.cursor_block = end,
                _ => return Ok(Some(left)),
            }
        }
    }
}
