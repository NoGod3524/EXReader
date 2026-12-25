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
use pages::{PagePatch, PagePlan, apply_page_patch};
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
    start: usize,
    len: usize,
    shape: Arc<Shape>,
}

#[derive(Clone, Copy)]
struct BlockRef<'a> {
    model: &'a docx::EditBlock,
    start: usize,
    len: usize,
    shape: &'a Shape,
}

impl BlockRef<'_> {
    fn text(&self) -> Cow<'_, str> {
        joined(self.model)
    }
}

trait BlockView {
    fn len(&self) -> usize;
    fn get(&self, index: usize) -> Option<BlockRef<'_>>;
    fn block_start(&self, index: usize) -> usize {
        self.get(index).map_or(0, |b| b.start)
    }
}

fn joined(model: &docx::EditBlock) -> Cow<'_, str> {
    match &model.runs[..] {
        [] => Cow::Borrowed(""),
        [run] => Cow::Borrowed(&run.text),
        runs => Cow::Owned(runs.iter().map(|run| run.text.as_str()).collect()),
    }
}

struct BlockPatch {
    index: usize,
    model: Arc<docx::EditBlock>,
    start: usize,
    len: usize,
    shape: Arc<Shape>,
    delta_after: isize,
}

enum Patches {
    Empty,
    One(BlockPatch),
    Many(Vec<BlockPatch>),
}

impl Patches {
    fn as_slice(&self) -> &[BlockPatch] {
        match self {
            Self::Empty => &[],
            Self::One(patch) => std::slice::from_ref(patch),
            Self::Many(list) => list.as_slice(),
        }
    }

    fn push(&mut self, patch: BlockPatch) {
        match std::mem::replace(self, Self::Empty) {
            Self::Empty => *self = Self::One(patch),
            Self::One(first) => *self = Self::Many(vec![first, patch]),
            Self::Many(mut list) => {
                list.push(patch);
                *self = Self::Many(list);
            }
        }
    }
}

/// Keep all fallible work separate from the live snapshot and page cache.
enum Pending {
    Patched(Patches),
    Structural(Snapshot),
}

struct PatchedView<'a> {
    base: &'a Snapshot,
    patches: &'a [BlockPatch],
}

impl BlockView for PatchedView<'_> {
    fn len(&self) -> usize {
        self.base.blocks.len()
    }

    fn get(&self, index: usize) -> Option<BlockRef<'_>> {
        let mut block = self.base.get(index)?;
        // The last patch at or before this block carries the cumulative shift.
        let count = self.patches.partition_point(|p| p.index <= index);
        if let Some(p) = self.patches[..count].last() {
            if p.index == index {
                return Some(BlockRef {
                    model: &p.model,
                    start: p.start,
                    len: p.len,
                    shape: &p.shape,
                });
            }
            block.start = block.start.wrapping_add_signed(p.delta_after);
        }
        Some(block)
    }
}

#[derive(Default)]
enum Previous {
    #[default]
    None,
    /// Single block updated in place; every other block shares exact ID and content with `current`.
    Single {
        index: usize,
        model: Arc<docx::EditBlock>,
    },
    /// Multiple blocks updated in place (sorted by index); exact same ID order as `current`.
    SameLayout(Vec<(usize, Arc<docx::EditBlock>)>),
    /// Full block models from the preceding revision after a structural change.
    Full(Vec<Arc<docx::EditBlock>>),
}

#[derive(Default)]
struct Snapshot {
    models: Vec<Arc<docx::EditBlock>>,
    blocks: Vec<Block>,
    by_id: HashMap<EditId, usize>,
}

impl BlockView for Snapshot {
    fn len(&self) -> usize {
        self.blocks.len()
    }

    fn get(&self, index: usize) -> Option<BlockRef<'_>> {
        let b = self.blocks.get(index)?;
        Some(BlockRef {
            model: &self.models[index],
            start: b.start,
            len: b.len,
            shape: &b.shape,
        })
    }
}

impl Snapshot {
    fn total_span(&self) -> usize {
        self.blocks.last().map_or(0, |b| b.start + b.len + 1)
    }

    fn try_capture_in_place(
        &self,
        models: &[Arc<docx::EditBlock>],
        config: &LayoutConfig,
        font: Option<&Arc<FontSet>>,
        work: &mut EditWork,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Patches>> {
        if models.len() != self.models.len() {
            return Ok(None);
        }
        let len = models.len();
        let control = control.filter(|c| c.cancelled.is_some() || c.progress.is_some());
        let pairs = self.models.iter().zip(models).enumerate();
        // Check order before shaping anything. A later insertion or reorder
        // would otherwise discard earlier work and shape those blocks twice.
        let mut candidates = len..len;
        for (index, (old, new)) in pairs.clone() {
            if let Some(c) = control
                && index != 0
                && index.is_multiple_of(1024)
            {
                c.check_cancelled()?;
            }
            if Arc::ptr_eq(old, new) {
                continue;
            }
            if old.id != new.id {
                return Ok(None);
            }
            candidates.start = candidates.start.min(index);
            candidates.end = index + 1;
        }
        // Retain per-block polling for callers with callbacks. Other callers
        // can skip the verified shared prefix and suffix entirely.
        if control.is_some() {
            candidates = 0..len;
        }
        let mut patches = Patches::Empty;
        let mut running_delta: isize = 0;
        for (index, (old_model, m)) in pairs.take(candidates.end).skip(candidates.start) {
            if let Some(c) = control {
                c.poll(Stage::Layout, index as u64, len as u64)?;
            }
            if Arc::ptr_eq(m, old_model) || m == old_model {
                continue;
            }
            let old_block = &self.blocks[index];
            let Some(new_start) = old_block.start.checked_add_signed(running_delta) else {
                return Err(Error::limit("Editing text limit exceeded"));
            };
            if new_start >= Limits::MAX_TEXT {
                return Err(Error::limit("Editing text limit exceeded"));
            }
            let block_len = validate_block(m, new_start)?;
            if block_len >= Limits::MAX_TEXT - new_start {
                return Err(Error::limit("Editing text limit exceeded"));
            }
            let shape = if block_len == 0 {
                Shape::default()
            } else {
                work.paragraphs_shaped += 1;
                work.bytes_shaped += block_len;
                Shape::new(m, config, font.cloned(), control)?
            };
            // Both lengths are bounded by MAX_TEXT (64 MiB).
            let block_delta = block_len.cast_signed() - old_block.len.cast_signed();
            running_delta = running_delta
                .checked_add(block_delta)
                .ok_or_else(|| Error::limit("Editing text limit exceeded"))?;
            patches.push(BlockPatch {
                index,
                model: Arc::clone(m),
                start: new_start,
                len: block_len,
                shape: Arc::new(shape),
                delta_after: running_delta,
            });
        }
        if running_delta > 0 {
            let total = self
                .total_span()
                .checked_add_signed(running_delta)
                .ok_or_else(|| Error::limit("Editing text limit exceeded"))?;
            if total > Limits::MAX_TEXT {
                return Err(Error::limit("Editing text limit exceeded"));
            }
        }
        poll_control(control, Stage::Layout, len as u64, len as u64)?;
        Ok(Some(patches))
    }

    fn apply_patches(&mut self, patches: Patches) -> Previous {
        match patches {
            Patches::Empty => Previous::None,
            Patches::One(p) => {
                let old_model = std::mem::replace(&mut self.models[p.index], p.model);
                let b = &mut self.blocks[p.index];
                b.start = p.start;
                b.len = p.len;
                b.shape = p.shape;
                if p.delta_after != 0 {
                    for b in &mut self.blocks[p.index + 1..] {
                        b.start = b.start.wrapping_add_signed(p.delta_after);
                    }
                }
                Previous::Single {
                    index: p.index,
                    model: old_model,
                }
            }
            Patches::Many(list) => {
                let mut overrides = Vec::with_capacity(list.len());
                let mut iter = list.into_iter().peekable();
                while let Some(p) = iter.next() {
                    let old_model = std::mem::replace(&mut self.models[p.index], p.model);
                    overrides.push((p.index, old_model));
                    let b = &mut self.blocks[p.index];
                    b.start = p.start;
                    b.len = p.len;
                    b.shape = p.shape;
                    if p.delta_after != 0 {
                        let end = iter.peek().map_or(self.blocks.len(), |next| next.index);
                        for b in &mut self.blocks[p.index + 1..end] {
                            b.start = b.start.wrapping_add_signed(p.delta_after);
                        }
                    }
                }
                Previous::SameLayout(overrides)
            }
        }
    }

    fn capture(
        old: &Self,
        models_in: &[Arc<docx::EditBlock>],
        config: &LayoutConfig,
        font: Option<&Arc<FontSet>>,
        work: &mut EditWork,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let mut models = Vec::with_capacity(models_in.len());
        let mut blocks = Vec::with_capacity(models_in.len());
        let mut by_id = HashMap::with_capacity(models_in.len());
        let mut start = 0;
        let mut old_hint = 0usize;
        for (index, m) in models_in.iter().enumerate() {
            poll_control(control, Stage::Layout, index as u64, models_in.len() as u64)?;
            if m.id == 0 || by_id.insert(m.id, index).is_some() {
                return Err(Error::argument(
                    "Editing block IDs must be unique and nonzero",
                ));
            }
            usize::try_from(m.id).map_err(|_| Error::limit("Block ID cannot fit a glyph node"))?;
            let old_index = if let Some(om) = old.models.get(old_hint)
                && (Arc::ptr_eq(m, om) || om.id == m.id)
            {
                let i = old_hint;
                old_hint += 1;
                Some(i)
            } else {
                old.by_id.get(&m.id).copied().inspect(|&i| {
                    old_hint = i + 1;
                })
            };
            let (shape, len) = if let Some(i) = old_index
                && (Arc::ptr_eq(m, &old.models[i]) || m == &old.models[i])
            {
                (Arc::clone(&old.blocks[i].shape), old.blocks[i].len)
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
            models.push(Arc::clone(m));
            blocks.push(Block { start, len, shape });
            start += len + 1;
        }
        poll_control(
            control,
            Stage::Layout,
            models_in.len() as u64,
            models_in.len() as u64,
        )?;
        Ok(Self {
            models,
            blocks,
            by_id,
        })
    }

    fn find(&self, id: EditId) -> Option<BlockRef<'_>> {
        self.by_id.get(&id).and_then(|&i| self.get(i))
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
            first_block_id: next
                .models
                .get(first)
                .or_else(|| self.models.get(first))
                .map_or(0, |v| v.id),
            last_block_id: next.models[first..new_end]
                .last()
                .or_else(|| self.models[first..old_end].last())
                .map_or(0, |v| v.id),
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
    previous: Previous,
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
            previous: Previous::None,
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
        check_cancelled(control)?;
        let models = doc.edit_blocks();
        if models.len() > Limits::MAX_NODES {
            return Err(Error::limit("Editing block limit exceeded"));
        }
        let mut work = EditWork::default();
        let patches = if self.pages.is_empty() {
            None
        } else {
            self.current.try_capture_in_place(
                &models,
                &self.config,
                self.font.as_ref(),
                &mut work,
                control,
            )?
        };
        let (pending, mut dirty) = if let Some(patches) = patches {
            let dirty = match patches.as_slice() {
                [] => EditDirtyRange::default(),
                [head, rest @ ..] => {
                    let last = rest.last().unwrap_or(head);
                    EditDirtyRange {
                        old_first: head.index,
                        new_first: head.index,
                        old_end: last.index + 1,
                        new_end: last.index + 1,
                        first_block_id: head.model.id,
                        last_block_id: last.model.id,
                        ..Default::default()
                    }
                }
            };
            (Pending::Patched(patches), dirty)
        } else {
            work = EditWork::default();
            let next = Snapshot::capture(
                &self.current,
                &models,
                &self.config,
                self.font.as_ref(),
                &mut work,
                control,
            )?;
            let dirty = self.current.changes(&next);
            (Pending::Structural(next), dirty)
        };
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
        let page_patch = match &pending {
            Pending::Patched(patches) => {
                let view = PatchedView {
                    base: &self.current,
                    patches: patches.as_slice(),
                };
                self.plan_pages(&view, &mut dirty, &mut work, control)?
            }
            Pending::Structural(next) => self.plan_pages(next, &mut dirty, &mut work, control)?,
        };
        check_cancelled(control)?;
        let generated = page_patch.middle.len();
        let reused = work.prefix_pages + work.suffix_pages;
        let invalidated = self
            .cache
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .commit_patch(&self.pages, &page_patch);
        apply_page_patch(&mut self.pages, page_patch);
        self.previous = match pending {
            Pending::Patched(patches) => self.current.apply_patches(patches),
            Pending::Structural(next) => {
                Previous::Full(std::mem::replace(&mut self.current, next).models)
            }
        };
        self.layout.take();
        self.stats = EditReflowStats {
            revision,
            dirty,
            pages_repaginated: generated,
            pages_reused: reused,
            cache_invalidated: invalidated,
            page_count: self.pages.len(),
        };
        self.work = work;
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
        match &self.previous {
            Previous::None => Err(Error::argument("Unknown saved editing block")),
            Previous::Single {
                index: mod_idx,
                model: old_model,
            } => {
                let &index = self
                    .current
                    .by_id
                    .get(&id)
                    .ok_or_else(|| Error::argument("Unknown saved editing block"))?;
                if index != *mod_idx {
                    let old = joined(&self.current.models[index]);
                    if !old.is_char_boundary(offset) {
                        return Err(Error::argument("Invalid saved UTF-8 boundary"));
                    }
                    return self.anchor(id, offset);
                }
                self.restore_in_place_block(id, index, old_model, offset)
            }
            Previous::SameLayout(overrides) => {
                let &index = self
                    .current
                    .by_id
                    .get(&id)
                    .ok_or_else(|| Error::argument("Unknown saved editing block"))?;
                let Ok(pos) = overrides.binary_search_by_key(&index, |&(i, _)| i) else {
                    let old = joined(&self.current.models[index]);
                    if !old.is_char_boundary(offset) {
                        return Err(Error::argument("Invalid saved UTF-8 boundary"));
                    }
                    return self.anchor(id, offset);
                };
                self.restore_in_place_block(id, index, &overrides[pos].1, offset)
            }
            Previous::Full(previous) => {
                let old_index = previous
                    .iter()
                    .position(|b| b.id == id)
                    .ok_or_else(|| Error::argument("Unknown saved editing block"))?;
                let old = joined(&previous[old_index]);
                if !old.is_char_boundary(offset) {
                    return Err(Error::argument("Invalid saved UTF-8 boundary"));
                }
                let Some(&index) = self.current.by_id.get(&id) else {
                    for model in &previous[old_index + 1..] {
                        if self.current.find(model.id).is_some() {
                            return self.anchor(model.id, 0);
                        }
                    }
                    for model in previous[..old_index].iter().rev() {
                        if let Some(b) = self.current.find(model.id) {
                            return self.anchor(model.id, b.len);
                        }
                    }
                    let first = self
                        .current
                        .models
                        .first()
                        .ok_or_else(|| Error::argument("No editable anchor remains"))?;
                    return self.anchor(first.id, 0);
                };
                let new = joined(&self.current.models[index]);
                if new == old {
                    return self.anchor(id, offset);
                }
                // Splitting a paragraph keeps the original ID on the left. Require
                // a newly introduced right ID so ordinary tail deletion does not
                // accidentally jump into an existing repeated paragraph.
                if offset >= new.len()
                    && old.starts_with(new.as_ref())
                    && let Some(right) = self.current.models.get(index + 1)
                    && !previous.iter().any(|b| b.id == right.id)
                    && joined(right).starts_with(&old[new.len()..])
                {
                    return self.anchor(right.id, offset - new.len());
                }
                self.anchor(id, map_anchor_offset(&old, &new, offset))
            }
        }
    }

    fn restore_in_place_block(
        &self,
        id: EditId,
        index: usize,
        old_model: &docx::EditBlock,
        offset: usize,
    ) -> Result<EditViewAnchor> {
        let old = joined(old_model);
        if !old.is_char_boundary(offset) {
            return Err(Error::argument("Invalid saved UTF-8 boundary"));
        }
        let new = joined(&self.current.models[index]);
        if new == old {
            return self.anchor(id, offset);
        }
        self.anchor(id, map_anchor_offset(&old, &new, offset))
    }
}

fn map_anchor_offset(old: &str, new: &str, offset: usize) -> usize {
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
    if offset < prefix {
        offset
    } else if offset >= old.len() - suffix {
        new.len() - (old.len() - offset)
    } else {
        new.len() - suffix
    }
}
