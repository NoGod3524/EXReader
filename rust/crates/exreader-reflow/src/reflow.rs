// SPDX-License-Identifier: MIT

//! Incremental editing reflow pager and view-anchor restoration mirroring
//! `include/exr/reflow.h`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::{Glyph, LayoutBlock, Line, Page, PageKind, PagerCacheStats, WritingMode};
use exreader_core::error::{Control, Limits, Stage, check_cancelled, poll_control};
use exreader_formats::docx_edit as docx;

mod cache;
mod pages;
mod shape;
use cache::Cache;
use pages::PagePlan;
use shape::Shape;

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

/// Snapshot provider for the editing paginator. Both a full
/// [DOCX model](docx::EditDocument) and a lightweight [EditDoc] are accepted.
pub trait EditSource {
    /// Immutable blocks in logical order. IDs must be unique and nonzero.
    fn edit_blocks(&self) -> Cow<'_, [Arc<docx::EditBlock>]>;
}

impl EditSource for docx::EditDocument {
    fn edit_blocks(&self) -> Cow<'_, [Arc<docx::EditBlock>]> {
        Cow::Borrowed(self.snapshot_blocks())
    }
}

impl EditSource for EditDoc {
    fn edit_blocks(&self) -> Cow<'_, [Arc<docx::EditBlock>]> {
        Cow::Owned(
            self.blocks
                .iter()
                .map(|b| {
                    Arc::new(docx::EditBlock {
                        id: b.id,
                        props: docx::EditParaProps {
                            present: if b.page_break_before {
                                docx::EDIT_PAGE_BEFORE
                            } else {
                                0
                            },
                            page_break_before: b.page_break_before,
                            ..Default::default()
                        },
                        runs: vec![docx::EditRun::text(&b.text)],
                        ..Default::default()
                    })
                })
                .collect(),
        )
    }
}

/// Work actually performed during the most recent successful reflow.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EditWork {
    /// Paragraphs submitted to the inline layout engine.
    pub paragraphs_shaped: usize,
    /// Number of model UTF-8 bytes submitted, including unchanged context
    /// inside a modified paragraph needed for BiDi and ligature formation.
    pub bytes_shaped: usize,
    /// Lines placed into newly computed pages, including empty paragraphs.
    pub rows_placed: usize,
    /// Page plans shared before the changed region.
    pub prefix_pages: usize,
    /// Page plans shared after reaching an unchanged continuation.
    pub suffix_pages: usize,
}

struct Block {
    model: Arc<docx::EditBlock>,
    start: usize,
    len: usize,
    shape: Arc<Shape>,
}

impl Block {
    fn text(&self) -> Cow<'_, str> {
        joined(&self.model)
    }
}

fn joined(model: &docx::EditBlock) -> Cow<'_, str> {
    match &model.runs[..] {
        [] => Cow::Borrowed(""),
        [run] => Cow::Borrowed(&run.text),
        runs => Cow::Owned(runs.iter().map(|run| run.text.as_str()).collect()),
    }
}

#[derive(Default)]
struct Snapshot {
    blocks: Vec<Block>,
    by_id: HashMap<EditId, usize>,
}

impl Snapshot {
    fn capture(
        old: &Self,
        source: &impl EditSource,
        config: &LayoutConfig,
        font: Option<&Arc<FontSet>>,
        work: &mut EditWork,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let models = source.edit_blocks();
        if models.len() > Limits::MAX_NODES {
            return Err(Error::limit("Editing block limit exceeded"));
        }
        let mut blocks = Vec::with_capacity(models.len());
        let mut by_id = HashMap::with_capacity(models.len());
        let mut start = 0;
        for (index, m) in models.iter().enumerate() {
            poll_control(control, Stage::Layout, index as u64, models.len() as u64)?;
            if m.id == 0 || by_id.insert(m.id, index).is_some() {
                return Err(Error::argument(
                    "Editing block IDs must be unique and nonzero",
                ));
            }
            usize::try_from(m.id).map_err(|_| Error::limit("Block ID cannot fit a glyph node"))?;
            let (shape, len) = if let Some(b) = old.find(m.id)
                && (Arc::ptr_eq(m, &b.model) || m == &b.model)
            {
                (Arc::clone(&b.shape), b.len)
            } else {
                let len = validate_block(m, start)?;
                let shape = if len == 0 {
                    Shape::default()
                } else {
                    work.paragraphs_shaped += 1;
                    work.bytes_shaped += len;
                    Shape::new(m, config, font.cloned(), control)?
                };
                (Arc::new(shape), len)
            };
            if len >= Limits::MAX_TEXT - start {
                return Err(Error::limit("Editing text limit exceeded"));
            }
            blocks.push(Block {
                model: Arc::clone(m),
                start,
                len,
                shape,
            });
            start += len + 1;
        }
        poll_control(
            control,
            Stage::Layout,
            models.len() as u64,
            models.len() as u64,
        )?;
        Ok(Self { blocks, by_id })
    }

    fn find(&self, id: EditId) -> Option<&Block> {
        self.by_id.get(&id).map(|&i| &self.blocks[i])
    }

    fn changes(&self, next: &Self) -> EditDirtyRange {
        // Shared shapes are handed out only after verifying the entire model
        // block. This also handles repeated text and independently decoded IDs.
        let shared = |(a, b): &(&Block, &Block)| Arc::ptr_eq(&a.shape, &b.shape);
        let (a, b) = (&self.blocks, &next.blocks);
        let first = a.iter().zip(b).take_while(shared).count();
        let tail = a[first..]
            .iter()
            .rev()
            .zip(b[first..].iter().rev())
            .take_while(shared)
            .count();
        let (old_end, new_end) = (a.len() - tail, b.len() - tail);
        EditDirtyRange {
            old_first: first,
            new_first: first,
            old_end,
            new_end,
            first_block_id: b
                .get(first)
                .or_else(|| a.get(first))
                .map_or(0, |v| v.model.id),
            last_block_id: b[first..new_end]
                .last()
                .or_else(|| a[first..old_end].last())
                .map_or(0, |v| v.model.id),
            ..Default::default()
        }
    }
}

fn validate_block(m: &docx::EditBlock, start: usize) -> Result<usize> {
    let p = &m.props;
    if !matches!(
        m.kind,
        docx::EditBlockKind::Paragraph | docx::EditBlockKind::PageBreak
    ) || (p.present & docx::EDIT_KEEP_NEXT != 0 && p.keep_next)
        || (p.present & docx::EDIT_NUMBERING != 0 && p.numbering_id != 0)
        || m.runs.iter().any(|r| r.kind != docx::EditRunKind::Text)
    {
        return Err(Error::unsupported(
            "Editing reflow requires text paragraphs or page breaks without numbering or keep-next",
        ));
    }
    if m.runs.len() > Limits::MAX_NODES / 2 - 3 {
        return Err(Error::limit("Too many editing runs"));
    }
    let mut len = 0;
    for run in &m.runs {
        if run.text.len() >= Limits::MAX_TEXT - start - len {
            return Err(Error::limit("Editing text limit exceeded"));
        }
        len += run.text.len();
    }
    Ok(len)
}

/// Snapshot-based editing pager. Page plans refer to paragraph-local line
/// runs. Complete page layouts are created only on request.
pub struct EditPager {
    font: Option<Arc<FontSet>>,
    config: LayoutConfig,
    current: Snapshot,
    previous: Vec<Arc<docx::EditBlock>>,
    pages: Vec<PagePlan>,
    layout: OnceLock<Layout>,
    cache: Mutex<Cache>,
    stats: EditReflowStats,
    work: EditWork,
}

impl std::fmt::Debug for EditPager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditPager")
            .field("revision", &self.stats.revision)
            .field("pages", &self.pages.len())
            .finish_non_exhaustive()
    }
}

impl EditPager {
    /// Create an editing pager from either supported model.
    pub fn create(
        doc: &impl EditSource,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
    ) -> Result<Self> {
        Self::create_with_control(doc, font, config, None)
    }

    /// Create an editing pager with synchronous progress and cancellation.
    pub fn create_with_control(
        doc: &impl EditSource,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        validate_config(config)?;
        if config.user_css.as_ref().is_some_and(|css| !css.is_empty()) {
            return Err(Error::unsupported(
                "Editing styles are supplied by the model",
            ));
        }
        let mut pager = Self {
            font,
            config: config.clone(),
            current: Snapshot::default(),
            previous: Vec::new(),
            pages: Vec::new(),
            layout: OnceLock::new(),
            cache: Mutex::default(),
            stats: EditReflowStats::default(),
            work: EditWork::default(),
        };
        pager.layout_after_with_control(doc, 0, control)?;
        Ok(pager)
    }

    /// Reflow a model or a replacement snapshot. The hint never overrides
    /// verified differences, even for multi-command transactions.
    pub fn layout_after(
        &mut self,
        doc: &impl EditSource,
        changed_block_id: EditId,
    ) -> Result<usize> {
        self.layout_after_with_control(doc, changed_block_id, None)
    }

    /// Prepare an update, then commit it atomically. On cancellation or
    /// failure the prior revision, directory and borrowed-page cache survive.
    pub fn layout_after_with_control(
        &mut self,
        doc: &impl EditSource,
        _hint: EditId,
        control: Option<&Control<'_>>,
    ) -> Result<usize> {
        let mut work = EditWork::default();
        let next = Snapshot::capture(
            &self.current,
            doc,
            &self.config,
            self.font.as_ref(),
            &mut work,
            control,
        )?;
        let mut dirty = self.current.changes(&next);
        if !self.pages.is_empty()
            && dirty.old_end == dirty.old_first
            && dirty.new_end == dirty.new_first
        {
            self.work = EditWork {
                prefix_pages: self.pages.len(),
                ..work
            };
            self.stats = EditReflowStats {
                revision: self.stats.revision,
                page_count: self.pages.len(),
                pages_reused: self.pages.len(),
                ..Default::default()
            };
            return Ok(0);
        }
        let revision = self
            .stats
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::limit("Editing revision exhausted"))?;
        let pages = self.paginate(&next, &mut dirty, &mut work, control)?;
        let previous = self
            .current
            .blocks
            .iter()
            .map(|b| Arc::clone(&b.model))
            .collect();
        check_cancelled(control)?;
        let reused = work.prefix_pages + work.suffix_pages;
        let generated = pages.len() - reused;
        let invalidated = self
            .cache
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .commit(&self.pages, &pages, &work);
        self.previous = previous;
        self.current = next;
        self.layout.take();
        self.stats = EditReflowStats {
            revision,
            dirty,
            pages_repaginated: generated,
            pages_reused: reused,
            cache_invalidated: invalidated,
            page_count: pages.len(),
        };
        self.work = work;
        self.pages = pages;
        Ok(generated)
    }

    /// Latest successful reflow statistics.
    pub fn reflow_statistics(&self) -> EditReflowStats {
        self.stats
    }

    /// Paragraph shaping and pagination work for the latest successful update.
    pub fn work_statistics(&self) -> EditWork {
        self.work
    }

    /// Total number of pages, including one empty page for an empty model.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Materialize and borrow the full snapshot on explicit request. Edits
    /// never call this method, and discard any earlier materialization.
    pub fn layout(&self) -> &Layout {
        self.layout.get_or_init(|| {
            self.current
                .compose(&self.pages, &self.config, self.font.clone())
        })
    }

    fn anchor(&self, id: EditId, offset: usize) -> Result<EditViewAnchor> {
        let block = self
            .current
            .find(id)
            .ok_or_else(|| Error::argument("Unknown editing anchor block"))?;
        if !block.text().is_char_boundary(offset) {
            return Err(Error::argument(
                "An anchor requires a valid UTF-8 byte boundary",
            ));
        }
        let pos = block.start + offset;
        let page_index = self
            .pages
            .partition_point(|p| p.source_start <= pos)
            .saturating_sub(1);
        Ok(EditViewAnchor {
            page_index,
            byte_offset: offset,
            block_id: id,
            revision: self.stats.revision,
            page_offset: pos.saturating_sub(self.pages[page_index].source_start),
        })
    }

    /// Capture a valid UTF-8 boundary within the specified block and page.
    pub fn anchor_capture(
        &self,
        page_index: usize,
        block_id: EditId,
        byte_offset: usize,
    ) -> Result<EditViewAnchor> {
        let anchor = self.anchor(block_id, byte_offset)?;
        if page_index != anchor.page_index {
            return Err(Error::argument("The editing anchor is on a different page"));
        }
        Ok(anchor)
    }

    /// Restore a current or previous revision anchor with right affinity.
    pub fn anchor_restore(&self, before: &EditViewAnchor) -> Result<EditViewAnchor> {
        let id = before.block_id;
        let offset = before.byte_offset;
        if before.revision == self.stats.revision {
            return self.anchor(id, offset);
        }
        if before.revision == 0 || before.revision != self.stats.revision - 1 {
            return Err(Error::argument("Editing anchor has expired"));
        }
        let old_index = self
            .previous
            .iter()
            .position(|b| b.id == id)
            .ok_or_else(|| Error::argument("Unknown saved editing block"))?;
        let old = joined(&self.previous[old_index]);
        if !old.is_char_boundary(offset) {
            return Err(Error::argument("Invalid saved UTF-8 boundary"));
        }
        let Some(&index) = self.current.by_id.get(&id) else {
            for model in &self.previous[old_index + 1..] {
                if self.current.find(model.id).is_some() {
                    return self.anchor(model.id, 0);
                }
            }
            for model in self.previous[..old_index].iter().rev() {
                if let Some(b) = self.current.find(model.id) {
                    return self.anchor(model.id, b.len);
                }
            }
            let first = self
                .current
                .blocks
                .first()
                .ok_or_else(|| Error::argument("No editable anchor remains"))?;
            return self.anchor(first.model.id, 0);
        };
        let new = self.current.blocks[index].text();
        if new == old {
            return self.anchor(id, offset);
        }
        // Splitting a paragraph keeps the original ID on the left. Require
        // a newly introduced right ID so ordinary tail deletion does not
        // accidentally jump into an existing repeated paragraph.
        if offset >= new.len()
            && old.starts_with(new.as_ref())
            && let Some(right) = self.current.blocks.get(index + 1)
            && !self.previous.iter().any(|b| b.id == right.model.id)
            && right.text().starts_with(&old[new.len()..])
        {
            return self.anchor(right.model.id, offset - new.len());
        }
        let prefix: usize = old
            .chars()
            .zip(new.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum();
        let suffix: usize = old[prefix..]
            .chars()
            .rev()
            .zip(new[prefix..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum();
        let mapped = if offset < prefix {
            offset
        } else if offset >= old.len() - suffix {
            new.len() - (old.len() - offset)
        } else {
            new.len() - suffix
        };
        self.anchor(id, mapped)
    }
}
