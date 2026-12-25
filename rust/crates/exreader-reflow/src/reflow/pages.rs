// SPDX-License-Identifier: MIT

//! Pagination operates on intrinsic line metrics. Only generated pages run
//! the vertical fitting loop. A plan owns no absolute block or glyph offsets
//! in its rows, so even a shifted suffix can keep the same row allocation.

use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Cursor {
    block: usize,
    line: usize,
}

#[derive(Clone, Copy)]
struct Row {
    relative_block: usize,
    line: usize,
    y: f32,
}

#[derive(Clone)]
pub(super) struct PagePlan {
    start: Cursor,
    pub source_start: usize,
    source_end: usize,
    remaining: f32,
    sealed: bool,
    rows: Arc<[Row]>,
}

impl Block {
    fn spacing(&self, config: &LayoutConfig) -> (f32, f32) {
        let p = &self.model.props;
        if p.present & docx::EDIT_SPACING == 0 {
            (0.0, config.page.paragraph_spacing)
        } else {
            (p.space_before as f32 / 15.0, p.space_after as f32 / 15.0)
        }
    }

    fn keep_lines(&self) -> bool {
        let p = &self.model.props;
        p.present & docx::EDIT_KEEP_LINES != 0 && p.keep_lines
    }

    fn row_height(&self, line: usize, config: &LayoutConfig) -> f32 {
        self.shape
            .lines
            .get(line)
            .map_or(config.page.font_size * config.page.line_height, |l| {
                l.height
            })
    }

    fn needs_page(&self, line: usize, remaining: f32, config: &LayoutConfig) -> bool {
        let p = &self.model.props;
        if line == 0 && p.present & docx::EDIT_PAGE_BEFORE != 0 && p.page_break_before {
            return true;
        }
        let mut height = self.row_height(line, config);
        if line == 0 {
            let room = config.page.height - 2.0 * config.page.margin;
            if self.keep_lines() && self.shape.height <= room {
                height = height.max(self.shape.height);
            }
            height += self.spacing(config).0;
        }
        height > remaining + 0.001
    }
}

impl Snapshot {
    fn make_page(
        &self,
        start: Cursor,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
        work: &mut EditWork,
    ) -> Result<(PagePlan, Cursor)> {
        let mut cursor = start;
        let mut rows = Vec::new();
        let bottom = config.page.height - config.page.margin;
        let mut y = config.page.margin;
        let mut source_start = self.blocks.get(start.block).map_or(0, |b| b.start);
        let mut source_end = source_start;
        let mut sealed = false;
        while let Some(b) = self.blocks.get(cursor.block) {
            check_cancelled(control)?;
            if b.model.kind == docx::EditBlockKind::PageBreak {
                cursor.block += 1;
                if !rows.is_empty() {
                    sealed = true;
                    break;
                }
                continue;
            }
            let line = cursor.line;
            if !rows.is_empty() && b.needs_page(line, bottom - y, config) {
                break;
            }
            let (before, after) = b.spacing(config);
            if line == 0 {
                y += before;
            }
            if rows.is_empty() {
                source_start = b.start + b.shape.lines.get(line).map_or(0, |l| l.start);
            }
            source_end = b.start + b.shape.lines.get(line).map_or(b.len, |l| l.end);
            rows.push(Row {
                relative_block: cursor.block - start.block,
                line,
                y,
            });
            work.rows_placed += 1;
            y += b.row_height(line, config);
            cursor.line += 1;
            if cursor.line >= b.shape.lines.len() {
                cursor.line = 0;
                cursor.block += 1;
                y += after;
            }
        }
        Ok((
            PagePlan {
                start,
                source_start,
                source_end,
                remaining: bottom - y,
                sealed,
                rows: rows.into(),
            },
            cursor,
        ))
    }

    pub(super) fn compose(
        &self,
        plans: &[PagePlan],
        config: &LayoutConfig,
        font: Option<Arc<FontSet>>,
    ) -> Layout {
        let mut pages = Vec::with_capacity(plans.len());
        let mut lines = Vec::new();
        let mut glyphs = Vec::new();
        let mut blocks: Vec<LayoutBlock> = Vec::new();
        for (page, plan) in plans.iter().enumerate() {
            let line_start = lines.len();
            for row in plan.rows.iter() {
                let block = &self.blocks[plan.start.block + row.relative_block];
                let Some(mut line) = block.shape.lines.get(row.line).copied() else {
                    // Empty paragraphs affect fitting but have no glyphs.
                    continue;
                };
                let node = block.model.id as usize;
                let source = block.start;
                let glyph_start = glyphs.len();
                for mut glyph in block.shape.glyphs_for(line).iter().copied() {
                    glyph.page = page;
                    glyph.node = node;
                    glyph.start += source;
                    glyph.end += source;
                    glyph.cluster_start += source;
                    glyph.cluster_end += source;
                    glyph.baseline = row.y + (glyph.baseline - line.y);
                    glyphs.push(glyph);
                }
                line.start += source;
                line.end += source;
                line.y = row.y;
                line.glyph_start = glyph_start;
                line.page = page;
                if let Some(last) = blocks
                    .last_mut()
                    .filter(|b| b.node == node && b.page == page)
                {
                    last.end = line.end;
                    last.line_count += 1;
                } else {
                    blocks.push(LayoutBlock {
                        kind: crate::BlockKind::Body,
                        node,
                        start: line.start,
                        end: line.end,
                        page,
                        line_start: lines.len(),
                        line_count: 1,
                        chapter_index: 0,
                        starts_chapter: false,
                    });
                }
                lines.push(line);
            }
            pages.push(Page {
                start: plan.source_start,
                end: plan.source_end,
                line_start,
                line_count: lines.len() - line_start,
                box_start: 0,
                box_count: 0,
            });
        }
        Layout::from_parts(
            config.page.width,
            config.page.height,
            WritingMode::HorizontalTb,
            pages,
            lines,
            glyphs,
            Vec::new(),
            blocks,
            vec![PageKind::Body; plans.len()],
            Arc::default(),
            font,
        )
    }
}

impl EditPager {
    fn first_change(&self, next: &Snapshot, first: usize) -> Cursor {
        let mut cursor = Cursor {
            block: first,
            line: 0,
        };
        if let (Some(a), Some(b)) = (self.current.blocks.get(first), next.blocks.get(first))
            && a.model.id == b.model.id
            && a.model.props == b.model.props
            && !b.keep_lines()
        {
            // Compare actual shaped clusters, flags, colors and geometry. A
            // text prefix alone says nothing about ligatures or BiDi levels.
            cursor.line = a
                .shape
                .shared_lines(&b.shape)
                .min(a.shape.lines.len().saturating_sub(1))
                .min(b.shape.lines.len().saturating_sub(1));
        }
        cursor
    }

    fn restart(&self, next: &Snapshot, dirty: &mut EditDirtyRange) -> Cursor {
        if self.pages.is_empty() {
            return Cursor::default();
        }
        let change = self.first_change(next, dirty.old_first);
        let mut index = self
            .pages
            .partition_point(|p| p.start <= change)
            .saturating_sub(1);
        let mut cursor = self.pages[index].start;
        let next_block = next.blocks.get(change.block);
        // Edits that remove a forced break, reduce leading or shorten a kept
        // paragraph can pull a row onto the preceding page.
        if cursor == change && index > 0 {
            let prev = &self.pages[index - 1];
            if !prev.sealed
                && next_block.is_some_and(|b| {
                    b.model.kind == docx::EditBlockKind::PageBreak
                        || !b.needs_page(change.line, prev.remaining, &self.config)
                })
            {
                index -= 1;
                cursor = prev.start;
            }
        } else if change.block == self.current.blocks.len()
            && let Some(b) = next_block
            && let Some(last) = self.pages.last()
            && !last.rows.is_empty()
            && (last.sealed
                || (b.model.kind != docx::EditBlockKind::PageBreak
                    && b.needs_page(0, last.remaining, &self.config)))
        {
            // Appending to a sealed or full page starts a new page.
            index = self.pages.len();
            cursor = change;
        }
        dirty.first_page = index;
        dirty.end_page = self
            .pages
            .partition_point(|p| p.start.block < dirty.old_end)
            .max((index + 1).min(self.pages.len()));
        cursor
    }

    pub(super) fn paginate(
        &self,
        next: &Snapshot,
        dirty: &mut EditDirtyRange,
        work: &mut EditWork,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PagePlan>> {
        let mut cursor = self.restart(next, dirty);
        let mut result = self.pages[..dirty.first_page].to_vec();
        work.prefix_pages = result.len();
        while cursor.block < next.blocks.len() || result.is_empty() {
            check_cancelled(control)?;
            if result.len() > work.prefix_pages
                && cursor.block >= dirty.new_end
                && cursor.block < next.blocks.len()
            {
                let old = Cursor {
                    block: dirty.old_end + (cursor.block - dirty.new_end),
                    line: cursor.line,
                };
                if let Ok(index) = self.pages.binary_search_by_key(&old, |p| p.start) {
                    let old_base = self.current.blocks[old.block].start;
                    let new_base = next.blocks[cursor.block].start;
                    for plan in &self.pages[index..] {
                        let mut plan = plan.clone();
                        plan.start.block = cursor.block + (plan.start.block - old.block);
                        plan.source_start = new_base + (plan.source_start - old_base);
                        plan.source_end = new_base + (plan.source_end - old_base);
                        result.push(plan);
                        work.suffix_pages += 1;
                    }
                    break;
                }
            }
            let (page, end) = next.make_page(cursor, &self.config, control, work)?;
            result.push(page);
            cursor = end;
            if cursor.block == next.blocks.len() {
                break;
            }
        }
        Ok(result)
    }
}
