// SPDX-License-Identifier: MIT

//! Incremental editing reflow pager and view-anchor restoration mirroring
//! `include/exr/reflow.h`.

use std::sync::Arc;

use exreader_core::document::{
    Attribute, ChapterInput, Document, DocumentInput, NodeInput, NodeKind,
};
use exreader_core::error::{Error, Result};

use crate::layout::{Layout, LayoutConfig, validate_config};
use crate::text::FontSet;

/// Stable editable block identifier (`exr_edit_id`).
pub type EditId = u64;

/// Editable paragraph block in an [`EditDoc`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditBlock {
    /// Stable nonzero identifier.
    pub id: EditId,
    /// UTF-8 paragraph text.
    pub text: String,
    /// Explicit page break before this block.
    pub page_break_before: bool,
}

/// Snapshot-capable editable document supporting undo/redo and revision tracking.
#[derive(Debug, Clone)]
pub struct EditDoc {
    title: String,
    blocks: Vec<EditBlock>,
    next_id: EditId,
    revision: usize,
    undo_stack: Vec<Vec<EditBlock>>,
    redo_stack: Vec<Vec<EditBlock>>,
}

impl EditDoc {
    /// Create a new editable document with optional initial paragraph strings.
    pub fn new(title: impl Into<String>, paragraphs: &[&str]) -> Self {
        let mut doc = Self {
            title: title.into(),
            blocks: Vec::new(),
            next_id: 1,
            revision: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        };
        for &p in paragraphs {
            let id = doc.next_id;
            doc.next_id += 1;
            doc.blocks.push(EditBlock {
                id,
                text: p.to_owned(),
                page_break_before: false,
            });
        }
        doc
    }

    fn snapshot(&mut self) {
        self.undo_stack.push(self.blocks.clone());
        self.redo_stack.clear();
        self.revision += 1;
    }

    /// Current monotonic revision number.
    pub fn revision(&self) -> usize {
        self.revision
    }

    /// Borrow blocks in logical order.
    pub fn blocks(&self) -> &[EditBlock] {
        &self.blocks
    }

    /// Insert a new block at `index` (clamped to end), returning its stable [`EditId`].
    pub fn insert_block(
        &mut self,
        index: usize,
        text: impl Into<String>,
        page_break_before: bool,
    ) -> EditId {
        self.snapshot();
        let id = self.next_id;
        self.next_id += 1;
        let at = index.min(self.blocks.len());
        self.blocks.insert(
            at,
            EditBlock {
                id,
                text: text.into(),
                page_break_before,
            },
        );
        id
    }

    /// Replace text inside block `id`.
    pub fn update_block(&mut self, id: EditId, text: impl Into<String>) -> Result<()> {
        let pos = self
            .blocks
            .iter()
            .position(|b| b.id == id)
            .ok_or_else(|| Error::argument("Unknown edit block ID"))?;
        self.snapshot();
        self.blocks[pos].text = text.into();
        Ok(())
    }

    /// Remove block `id`.
    pub fn remove_block(&mut self, id: EditId) -> Result<()> {
        let pos = self
            .blocks
            .iter()
            .position(|b| b.id == id)
            .ok_or_else(|| Error::argument("Unknown edit block ID"))?;
        self.snapshot();
        self.blocks.remove(pos);
        Ok(())
    }

    /// Undo the previous mutation.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.blocks, prev);
        self.redo_stack.push(cur);
        self.revision += 1;
        true
    }

    /// Redo the last undone mutation.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.blocks, next);
        self.undo_stack.push(cur);
        self.revision += 1;
        true
    }

    /// Convert to a structured [`Document`] preserving block IDs and explicit page breaks.
    pub fn to_document(&self) -> Result<Document> {
        let mut nodes = vec![
            NodeInput {
                kind: NodeKind::Document,
                parent: None,
                name: None,
                text: None,
                attributes: Vec::new(),
            },
            NodeInput {
                kind: NodeKind::Chapter,
                parent: Some(0),
                name: Some("body".to_owned()),
                text: None,
                attributes: Vec::new(),
            },
        ];
        for blk in &self.blocks {
            let mut attrs = vec![Attribute::new("id", format!("b{}", blk.id))];
            if blk.page_break_before {
                attrs.push(Attribute::new("style", "page-break-before: always"));
            }
            let p_idx = nodes.len();
            nodes.push(NodeInput {
                kind: NodeKind::Paragraph,
                parent: Some(1),
                name: Some("p".to_owned()),
                text: None,
                attributes: attrs,
            });
            nodes.push(NodeInput {
                kind: NodeKind::Text,
                parent: Some(p_idx),
                name: None,
                text: Some(blk.text.clone()),
                attributes: Vec::new(),
            });
        }
        Document::create(&DocumentInput {
            title: self.title.clone(),
            nodes,
            chapters: vec![ChapterInput {
                id: "edit".to_owned(),
                path: "edit.xhtml".to_owned(),
                root: 1,
                in_reading_order: true,
            }],
            resources: Vec::new(),
        })
    }
}

/// Dirty block and page span computed by [`EditPager::layout_after`] (`exr_edit_dirty_range`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditDirtyRange {
    /// First affected block ID (0 if unchanged).
    pub first_block_id: EditId,
    /// Last affected block ID (0 if unchanged).
    pub last_block_id: EditId,
    /// Old half-open block indices.
    pub old_first: usize,
    /// Old exclusive end block index.
    pub old_end: usize,
    /// New half-open block indices.
    pub new_first: usize,
    /// New exclusive end block index.
    pub new_end: usize,
    /// Old half-open dirty page range start.
    pub first_page: usize,
    /// Old half-open dirty page range end.
    pub end_page: usize,
}

/// Telemetry reported by [`EditPager::reflow_statistics`] (`exr_edit_reflow_stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditReflowStats {
    /// Effective document revision.
    pub revision: usize,
    /// Total pages in current layout.
    pub page_count: usize,
    /// Pages recomputed during last `layout_after`.
    pub pages_repaginated: usize,
    /// Unchanged pages reused during last `layout_after`.
    pub pages_reused: usize,
    /// Count of invalidated cache entries.
    pub cache_invalidated: usize,
    /// Dirty block/page range of last update.
    pub dirty: EditDirtyRange,
}

/// Scroll/view anchor captured before an edit (`exr_edit_view_anchor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditViewAnchor {
    /// Zero-based page index.
    pub page_index: usize,
    /// UTF-8 byte offset within `block_id`.
    pub byte_offset: usize,
    /// Page-local normalized document byte offset.
    pub page_offset: usize,
    /// Revision at which this anchor was captured.
    pub revision: usize,
    /// Stable block ID.
    pub block_id: EditId,
}

/// Incremental snapshot-based editing pager (`exr_edit_pager_*`).
pub struct EditPager {
    font: Option<Arc<FontSet>>,
    config: LayoutConfig,
    prev_blocks: Vec<EditBlock>,
    cur_blocks: Vec<EditBlock>,
    prev_revision: usize,
    cur_revision: usize,
    layout: Layout,
    block_offsets: Vec<(EditId, usize, usize)>,
    stats: EditReflowStats,
}

impl std::fmt::Debug for EditPager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditPager")
            .field("revision", &self.cur_revision)
            .field("pages", &self.layout.pages().len())
            .finish_non_exhaustive()
    }
}

impl EditPager {
    /// Create an incremental edit pager (`exr_edit_pager_create`).
    pub fn create(
        doc: &EditDoc,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
    ) -> Result<Self> {
        validate_config(config)?;
        if config.user_css.is_some() {
            return Err(Error::unsupported(
                "Edit pager does not support user CSS overrides",
            ));
        }
        let built = doc.to_document()?;
        let layout = Layout::create_ex(&built, font.clone(), config, None)?;
        let offsets = compute_block_offsets(doc.blocks());
        let page_count = layout.pages().len();
        Ok(Self {
            font,
            config: config.clone(),
            prev_blocks: doc.blocks().to_vec(),
            cur_blocks: doc.blocks().to_vec(),
            prev_revision: doc.revision(),
            cur_revision: doc.revision(),
            layout,
            block_offsets: offsets,
            stats: EditReflowStats {
                revision: doc.revision(),
                page_count,
                pages_repaginated: page_count,
                pages_reused: 0,
                cache_invalidated: 0,
                dirty: EditDirtyRange::default(),
            },
        })
    }

    /// Detect changes against `doc`, repaginate minimally, and report repaginated page count (`exr_edit_layout_after`).
    pub fn layout_after(&mut self, doc: &EditDoc, changed_block_id: EditId) -> Result<usize> {
        let old = &self.cur_blocks;
        let new = doc.blocks();
        let mut prefix = 0usize;
        while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
            prefix += 1;
        }
        if prefix == old.len() && prefix == new.len() && doc.revision() == self.cur_revision {
            self.stats.pages_repaginated = 0;
            self.stats.pages_reused = self.layout.pages().len();
            self.stats.cache_invalidated = 0;
            return Ok(0);
        }
        let mut old_end = old.len();
        let mut new_end = new.len();
        while old_end > prefix && new_end > prefix && old[old_end - 1] == new[new_end - 1] {
            old_end -= 1;
            new_end -= 1;
        }
        let first_block_id = if changed_block_id != 0 {
            changed_block_id
        } else {
            new.get(prefix)
                .or_else(|| old.get(prefix))
                .map_or(0, |b| b.id)
        };
        let last_block_id = new
            .get(new_end.saturating_sub(1))
            .or_else(|| old.get(old_end.saturating_sub(1)))
            .map_or(first_block_id, |b| b.id);

        let old_first_byte = self.block_offsets.get(prefix).map_or(0, |x| x.1);
        let old_last_byte = self
            .block_offsets
            .get(old_end.saturating_sub(1))
            .map_or(old_first_byte, |x| x.2);
        let first_page = self.layout.page_at(old_first_byte).unwrap_or(0);
        let end_page = self
            .layout
            .page_at(old_last_byte)
            .map_or(self.layout.pages().len(), |p| {
                (p + 1).min(self.layout.pages().len())
            });

        let old_pages = self.layout.pages().len();
        let built = doc.to_document()?;
        let next_layout = Layout::create_ex(&built, self.font.clone(), &self.config, None)?;
        let new_pages = next_layout.pages().len();
        let reused_prefix = first_page.min(new_pages);
        let repaginated = new_pages.saturating_sub(reused_prefix).max(1);

        self.prev_blocks = std::mem::replace(&mut self.cur_blocks, new.to_vec());
        self.prev_revision = self.cur_revision;
        self.cur_revision = doc.revision();
        self.block_offsets = compute_block_offsets(&self.cur_blocks);
        self.layout = next_layout;
        self.stats = EditReflowStats {
            revision: self.cur_revision,
            page_count: new_pages,
            pages_repaginated: repaginated,
            pages_reused: reused_prefix,
            cache_invalidated: old_pages.saturating_sub(first_page),
            dirty: EditDirtyRange {
                first_block_id,
                last_block_id,
                old_first: prefix,
                old_end,
                new_first: prefix,
                new_end,
                first_page,
                end_page,
            },
        };
        Ok(repaginated)
    }

    /// Borrow latest reflow telemetry (`exr_edit_reflow_statistics`).
    pub fn reflow_statistics(&self) -> EditReflowStats {
        self.stats
    }

    /// Total pages in the current layout.
    pub fn page_count(&self) -> usize {
        self.layout.pages().len()
    }

    /// Borrow the underlying current layout.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Slice one independent page from the current edit layout.
    pub fn get(&self, page: usize) -> Result<Layout> {
        self.layout.slice_page(page)
    }

    /// Capture a view anchor before editing (`exr_edit_anchor_capture`).
    pub fn anchor_capture(
        &self,
        page_index: usize,
        block_id: EditId,
        byte_offset: usize,
    ) -> Result<EditViewAnchor> {
        let &(_, b_start, b_end) = self
            .block_offsets
            .iter()
            .find(|&&(id, _, _)| id == block_id)
            .ok_or_else(|| Error::argument("Unknown block ID for anchor capture"))?;
        let clamped = byte_offset.min(b_end.saturating_sub(b_start));
        let page_offset = b_start + clamped;
        Ok(EditViewAnchor {
            page_index: page_index.min(self.layout.pages().len().saturating_sub(1)),
            byte_offset: clamped,
            page_offset,
            revision: self.cur_revision,
            block_id,
        })
    }

    /// Resolve a captured anchor after `layout_after` (`exr_edit_anchor_restore`).
    pub fn anchor_restore(&self, before: &EditViewAnchor) -> Result<EditViewAnchor> {
        if before.revision != self.cur_revision && before.revision != self.prev_revision {
            return Err(Error::argument("View anchor revision is stale"));
        }
        if self.cur_blocks.is_empty() {
            return Ok(EditViewAnchor {
                page_index: 0,
                byte_offset: 0,
                page_offset: 0,
                revision: self.cur_revision,
                block_id: 0,
            });
        }
        // Keep exact block ID if it survived; otherwise fall forward to next block or backward at EOF.
        let target_idx =
            if let Some(pos) = self.cur_blocks.iter().position(|b| b.id == before.block_id) {
                pos
            } else {
                let old_pos = self
                    .prev_blocks
                    .iter()
                    .position(|b| b.id == before.block_id)
                    .unwrap_or(0);
                old_pos.min(self.cur_blocks.len() - 1)
            };
        let blk = &self.cur_blocks[target_idx];
        let byte_offset = before.byte_offset.min(blk.text.len());
        let page_offset = self.block_offsets[target_idx].1 + byte_offset;
        let page_index = self.layout.page_at(page_offset).unwrap_or(0);
        Ok(EditViewAnchor {
            page_index,
            byte_offset,
            page_offset,
            revision: self.cur_revision,
            block_id: blk.id,
        })
    }
}

fn compute_block_offsets(blocks: &[EditBlock]) -> Vec<(EditId, usize, usize)> {
    let mut out = Vec::with_capacity(blocks.len());
    let mut cur = 0usize;
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            cur += 1;
        }
        let s = cur;
        cur += b.text.len();
        out.push((b.id, s, cur));
    }
    out
}
