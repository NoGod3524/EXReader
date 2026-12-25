// SPDX-License-Identifier: MIT

//! Disk-backed bounded inverted publication index (`exr_publication_index_*`).
//!
//! Part texts and posting blocks spill to a private temporary file in the
//! format of the C engine, so saved indexes work in both engines. A block holds
//! up to 4096 `(token, offset)` postings in sorted order. Tokens are folded
//! scalars and hashes of whole words. See `rust/docs/publication-index.md`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use exreader_core::error::{Control, Error, Limits, Result, Status, check_cancelled};

use crate::layout::TextPosition;
use crate::pager::{Publication, SearchResult};

mod filter;
mod legacy;
mod persist;
mod query;
mod text;

use filter::{BlockFilters, FeatureChain, PageKeys};
use query::{Block, BlockHead, Posts, Query};
use text::{PartText, TextWindow, Tokens};

/// Ignore Latin-1 accents and combining marks `U+0300..=U+036F` (`EXR_INDEX_IGNORE_DIACRITICS`).
pub const INDEX_IGNORE_DIACRITICS: u32 = 4;

/// Minimum allowed explicit memory budget (`512` bytes).
const MIN_MEMORY_LIMIT: usize = 512;
/// Budget share of the handle and the text window of a query.
const HANDLE_OVERHEAD: usize = 256;
/// Size of the stack window for text comparisons.
const WINDOW_BYTES: usize = 96;
const _: () = assert!(size_of::<PublicationIndex>() + WINDOW_BYTES <= HANDLE_OVERHEAD);

/// File header: magic, revision hash, directory hash, part count, indexed part
/// count, text bytes, file bytes, content hash. All integers are little-endian `u64`.
const HEADER_BYTES: usize = 64;
/// Part record: text position, text bytes, first block position, end position.
const PART_BYTES: usize = 32;
/// Block header: first scalar offset, last scalar offset, posting count.
const BLOCK_BYTES: usize = 24;
/// Posting: token key, text offset.
const POST_BYTES: usize = 16;
/// Largest number of postings in a block.
const MAX_BLOCK_POSTS: usize = 4096;
/// Workspace left for the text when only some pages of a block are read.
const TEXT_POSTS: usize = 256;

/// Resumable search cursor (`exr_index_cursor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IndexCursor {
    /// Next inclusive part-local UTF-8 byte position to inspect.
    pub next: TextPosition,
    /// True once all parts have been searched.
    pub done: bool,
}

/// Publication index statistics (`exr_index_stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IndexStats {
    /// Total indexed UTF-8 text bytes across linear parts.
    pub text_bytes: usize,
    /// Current in-memory footprint (handle + active buffer).
    pub memory_bytes: usize,
    /// Peak in-memory footprint observed on this index handle.
    pub peak_memory_bytes: usize,
    /// Backing temporary file size in bytes.
    pub disk_bytes: usize,
    /// Number of publication directory entries processed so far.
    pub indexed_parts: usize,
    /// Total publication directory entries.
    pub total_parts: usize,
    /// True once all directory entries have been indexed.
    pub complete: bool,
}

/// Token key and text offset, in block order.
type Post = (u64, u64);

fn encode_post((key, offset): Post) -> [u8; POST_BYTES] {
    let mut raw = [0; POST_BYTES];
    raw[..8].copy_from_slice(&key.to_le_bytes());
    raw[8..].copy_from_slice(&offset.to_le_bytes());
    raw
}

fn decode_post(raw: &[u8; POST_BYTES]) -> Post {
    let [key, offset] = decode_values(raw);
    (key, offset)
}

fn encode_values(values: &[u64], out: &mut [u8]) {
    for (bytes, value) in out.as_chunks_mut::<8>().0.iter_mut().zip(values) {
        *bytes = value.to_le_bytes();
    }
}

fn decode_values<const N: usize>(raw: &[u8]) -> [u64; N] {
    let mut values = [0; N];
    for (value, bytes) in values.iter_mut().zip(raw.as_chunks::<8>().0) {
        *value = u64::from_le_bytes(*bytes);
    }
    values
}

fn read_at(mut file: &File, at: u64, out: &mut [u8], context: &str) -> Result<()> {
    file.seek(SeekFrom::Start(at))
        .and_then(|_| file.read_exact(out))
        .map_err(|e| Error::io(format!("{context}: {e}")))
}

fn write_at(mut file: &File, at: u64, data: &[u8], context: &str) -> Result<()> {
    file.seek(SeekFrom::Start(at))
        .and_then(|_| file.write_all(data))
        .map_err(|e| Error::io(format!("{context}: {e}")))
}

/// Location of a part in the index file. Zero unless a linear part is indexed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PartRecord {
    text: u64,
    len: u64,
    blocks: u64,
    end: u64,
}

impl PartRecord {
    fn position(part: usize) -> u64 {
        (HEADER_BYTES + part * PART_BYTES) as u64
    }

    fn read(file: &File, part: usize) -> Result<Self> {
        let mut raw = [0; PART_BYTES];
        read_at(
            file,
            Self::position(part),
            &mut raw,
            "Cannot read index table",
        )?;
        let [text, len, blocks, end] = decode_values(&raw);
        Ok(Self {
            text,
            len,
            blocks,
            end,
        })
    }

    fn write(self, file: &File, part: usize) -> Result<()> {
        let mut raw = [0; PART_BYTES];
        encode_values(&[self.text, self.len, self.blocks, self.end], &mut raw);
        write_at(file, Self::position(part), &raw, "Cannot write index table")
    }
}

#[cfg(not(target_family = "wasm"))]
fn create_backing_file() -> Result<File> {
    tempfile::tempfile().map_err(|e| Error::io(format!("Failed to create index temp file: {e}")))
}

#[cfg(target_family = "wasm")]
fn create_backing_file() -> Result<File> {
    Err(Error::unsupported(
        "Disk-backed publication index is unavailable on wasm",
    ))
}

/// Block of the last stopped search. Lets a resumed one skip the blocks before it.
#[derive(Clone, Copy)]
struct Resume {
    part: usize,
    lo: usize,
    block: u64,
}

/// Disk-backed bounded index owned lazily by a [`Publication`].
pub(crate) struct PublicationIndex {
    file: File,
    total_parts: usize,
    indexed_parts: usize,
    text_bytes: usize,
    explicit_limit: usize,
    disk_bytes: u64,
    peak_memory_bytes: usize,
    /// The only workspace: collects, reads and copies postings and text.
    posts: Vec<[u8; POST_BYTES]>,
    filters: BlockFilters,
    resume: Option<Resume>,
}

impl std::fmt::Debug for PublicationIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicationIndex")
            .field("indexed_parts", &self.indexed_parts)
            .field("total_parts", &self.total_parts)
            .field("text_bytes", &self.text_bytes)
            .finish_non_exhaustive()
    }
}

/// Text of a part being indexed.
enum PartSource<'a> {
    Text(&'a str),
    /// `len` bytes at a position of another file.
    File {
        file: &'a File,
        at: u64,
        len: usize,
    },
}

impl PartSource<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::File { len, .. } => *len,
        }
    }
}

impl PublicationIndex {
    fn new(total_parts: usize, memory_limit: usize) -> Result<Self> {
        validate_memory_limit(memory_limit)?;
        let file = create_backing_file()?;
        let table_end = PartRecord::position(total_parts);
        file.set_len(table_end)
            .map_err(|e| Error::io(format!("Failed to initialize index table: {e}")))?;
        let mut index = Self {
            file,
            total_parts,
            indexed_parts: 0,
            text_bytes: 0,
            explicit_limit: memory_limit,
            disk_bytes: table_end,
            peak_memory_bytes: 0,
            posts: Vec::new(),
            filters: BlockFilters::default(),
            resume: None,
        };
        index.resize()?;
        Ok(index)
    }

    fn budget(&self) -> usize {
        if self.explicit_limit > 0 {
            self.explicit_limit
        } else {
            (self.text_bytes / 10 * 3 + self.text_bytes % 10 * 3 / 10).max(MIN_MEMORY_LIMIT)
        }
    }

    /// Fit the workspace and the filters to the current budget.
    fn resize(&mut self) -> Result<()> {
        let room = self.budget() - HANDLE_OVERHEAD;
        let count = (room / POST_BYTES).min(MAX_BLOCK_POSTS);
        if self.filters.memory_bytes() > room - count * POST_BYTES {
            self.filters.clear();
        }
        if self.posts.len() != count {
            self.posts = Vec::new();
            self.posts
                .try_reserve_exact(count)
                .map_err(|_| Error::new(Status::Memory, "Index workspace allocation failed"))?;
            self.posts.resize(count, [0; POST_BYTES]);
        }
        self.record_memory();
        Ok(())
    }

    fn memory_bytes(&self) -> usize {
        HANDLE_OVERHEAD + self.posts.capacity() * POST_BYTES + self.filters.memory_bytes()
    }

    fn record_memory(&mut self) {
        self.peak_memory_bytes = self.peak_memory_bytes.max(self.memory_bytes());
    }

    /// Memory available to the filters.
    fn filter_budget(&self) -> usize {
        self.budget() - HANDLE_OVERHEAD - self.posts.len() * POST_BYTES
    }

    pub(crate) fn stats(&self) -> IndexStats {
        IndexStats {
            text_bytes: self.text_bytes,
            memory_bytes: self.memory_bytes(),
            peak_memory_bytes: self.peak_memory_bytes,
            disk_bytes: self.disk_bytes as usize,
            indexed_parts: self.indexed_parts,
            total_parts: self.total_parts,
            complete: self.indexed_parts >= self.total_parts,
        }
    }

    /// Index the next directory entry.
    fn index_part(
        &mut self,
        publication: &Publication,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        let part = self.indexed_parts;
        if !publication.parts()[part].linear {
            self.indexed_parts += 1;
            return Ok(());
        }
        if let Some(text) = publication.try_cached_search_text(part) {
            return self.append_part(&PartSource::Text(&text), control);
        }
        let doc = publication.load_with_control(part, control)?;
        self.append_part(&PartSource::Text(doc.text()), control)
    }

    /// Append the text and postings of the next part, or leave the index unchanged.
    fn append_part(
        &mut self,
        source: &PartSource<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let (disk_bytes, text_bytes) = (self.disk_bytes, self.text_bytes);
        let result = self.write_part(source, control);
        if result.is_ok() {
            self.indexed_parts += 1;
        } else {
            self.disk_bytes = disk_bytes;
            self.text_bytes = text_bytes;
            self.filters.truncate(disk_bytes);
            // The original error is reported. Later writes replace the leftovers,
            // and a missing workspace is allocated again on the next use.
            let _ = self.file.set_len(disk_bytes);
            let _ = self.resize();
        }
        result
    }

    fn write_part(&mut self, source: &PartSource<'_>, control: Option<&Control<'_>>) -> Result<()> {
        let len = source.len();
        if len > Limits::MAX_TEXT || self.text_bytes.checked_add(len).is_none() {
            return Err(Error::limit("Index text exceeds limit"));
        }
        self.text_bytes += len;
        self.resize()?;
        let text = self.disk_bytes;
        match *source {
            PartSource::Text(s) => {
                for chunk in s.as_bytes().chunks(MAX_BLOCK_POSTS * POST_BYTES) {
                    check_cancelled(control)?;
                    self.append(chunk)?;
                }
                self.write_blocks(&mut &*s, control)?;
            }
            PartSource::File { file, at, len } => {
                let out = &self.file;
                let end = &mut self.disk_bytes;
                copy_range(file, at, len as u64, &mut self.posts, control, |chunk| {
                    write_at(out, *end, chunk, "Index write failed")?;
                    *end += chunk.len() as u64;
                    Ok(())
                })?;
                let mut buf = [0; WINDOW_BYTES];
                self.write_blocks(&mut TextWindow::new(file, at, len, &mut buf), control)?;
            }
        }
        let record = PartRecord {
            text,
            len: len as u64,
            blocks: text + len as u64,
            end: self.disk_bytes,
        };
        record.write(&self.file, self.indexed_parts)
    }

    fn append(&mut self, data: &[u8]) -> Result<()> {
        write_at(&self.file, self.disk_bytes, data, "Index write failed")?;
        self.disk_bytes += data.len() as u64;
        Ok(())
    }

    fn write_blocks(
        &mut self,
        text: &mut impl PartText,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let filter_budget = self.filter_budget();
        let mut tokens = Tokens::default();
        let mut chain = FeatureChain::default();
        let (mut used, mut lo, mut hi) = (0, 0, 0);
        while let Some(token) = tokens.next(text, control)? {
            // A scalar and the word starting there stay in one block.
            if used + 2 > self.posts.len() {
                self.flush_block(used, lo, hi)?;
                used = 0;
            }
            if used == 0 {
                lo = token.at;
                self.filters.begin(self.disk_bytes, filter_budget);
                self.record_memory();
            }
            hi = token.at;
            self.filters.add(&mut chain, token.ch, token.key);
            for key in [Some(token.key), token.word].into_iter().flatten() {
                self.posts[used] = encode_post((key, token.at as u64));
                used += 1;
            }
        }
        if used > 0 {
            self.flush_block(used, lo, hi)?;
        }
        Ok(())
    }

    fn flush_block(&mut self, used: usize, lo: usize, hi: usize) -> Result<()> {
        self.posts[..used].sort_unstable_by_key(decode_post);
        let mut pages = PageKeys::new();
        for (i, post) in self.posts[..used].iter().enumerate() {
            pages.add(i, decode_post(post).0);
        }
        let mut raw = [0; BLOCK_BYTES];
        encode_values(&[lo as u64, hi as u64, used as u64], &mut raw);
        self.append(&raw)?;
        let posts_at = self.disk_bytes;
        let data = self.posts[..used].as_flattened();
        write_at(&self.file, posts_at, data, "Index write failed")?;
        self.disk_bytes += data.len() as u64;
        let head = BlockHead {
            lo,
            hi,
            count: used,
            posts_at,
            end: self.disk_bytes,
        };
        self.filters.finish(head, pages);
        Ok(())
    }

    fn build(
        &mut self,
        publication: &Publication,
        max_parts: usize,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let pending = self.total_parts - self.indexed_parts;
        let count = if max_parts == 0 {
            pending
        } else {
            max_parts.min(pending)
        };
        for _ in 0..count {
            self.index_part(publication, control)?;
        }
        Ok(())
    }

    fn search(
        &mut self,
        publication: &Publication,
        query: &Query<'_>,
        cursor: &mut IndexCursor,
        max_results: usize,
        control: Option<&Control<'_>>,
        mut visit: impl FnMut(SearchResult) -> Result<bool>,
    ) -> Result<usize> {
        self.resize()?;
        let start = cursor.next;
        let mut next = start;
        let mut count = 0;
        for part in start.part..self.total_parts {
            check_cancelled(control)?;
            while self.indexed_parts <= part {
                self.index_part(publication, control)?;
            }
            if !publication.parts()[part].linear {
                continue;
            }
            let record = PartRecord::read(&self.file, part)?;
            let from = if part == start.part { start.offset } else { 0 };
            if from as u64 > record.len {
                return Err(Error::argument("Search offset exceeds part text"));
            }
            let mut at = match self.resume {
                Some(resume) if resume.part == part && resume.lo <= from => resume.block,
                _ => record.blocks,
            };
            while at < record.end {
                check_cancelled(control)?;
                let mut head = None;
                let mut anchor = None;
                if let Some(index) = self.filters.find(at)
                    && let Some(filter) = self.filters.get(index)
                {
                    head = Some(filter.head);
                    if filter.head.hi < from || query.excludes(&self.filters, index, record.end) {
                        at = filter.head.end;
                        continue;
                    }
                    anchor = query
                        .anchor(filter)
                        .filter(|a| a.range.len() + TEXT_POSTS <= self.posts.len());
                }
                let head = match head {
                    Some(head) => head,
                    None => BlockHead::read(&self.file, at, record.end)?
                        .filter(|h| (h.hi as u64) < record.len)
                        .ok_or_else(|| Error::io("Index temporary file is damaged"))?,
                };
                let block_at = at;
                at = head.end;
                if head.hi < from {
                    continue;
                }

                // Read the pages of one token and use the rest of the workspace
                // for the text, or else read the block and use a small window.
                let mut small = [0; WINDOW_BYTES];
                let mut window = &mut small[..];
                let mut first = 0;
                let (used, rest) = match &anchor {
                    Some(anchor) => {
                        first = anchor.range.start;
                        self.posts.split_at_mut(anchor.range.len())
                    }
                    None if head.count <= self.posts.len() => self.posts.split_at_mut(head.count),
                    None => self.posts.split_at_mut(0),
                };
                read_at(
                    &self.file,
                    head.posts_at + (first * POST_BYTES) as u64,
                    used.as_flattened_mut(),
                    "Cannot read index postings",
                )?;
                let posts = if let Some(anchor) = anchor {
                    let size = (head.hi - head.lo + WINDOW_BYTES).min(rest.len() * POST_BYTES);
                    window = &mut rest.as_flattened_mut()[..size];
                    Posts::Pages(used, anchor)
                } else if used.is_empty() {
                    Posts::Disk
                } else {
                    Posts::All(used)
                };
                let block = Block {
                    file: &self.file,
                    head,
                    posts,
                };
                let mut text =
                    TextWindow::new(&self.file, record.text, record.len as usize, window);
                let mut matches = query.matches(&block, from)?;
                while let Some((offset, length)) =
                    matches.next(query, &block, &mut text, control)?
                {
                    count += 1;
                    // Resuming inside the delivered scalar rounds forward.
                    next = TextPosition {
                        part,
                        offset: offset + 1,
                    };
                    let hit = SearchResult {
                        part,
                        offset,
                        length,
                    };
                    if !visit(hit)? || count == max_results {
                        self.resume = Some(Resume {
                            part,
                            lo: head.lo,
                            block: block_at,
                        });
                        *cursor = IndexCursor { next, done: false };
                        return Ok(count);
                    }
                }
            }
            next = TextPosition {
                part: part + 1,
                offset: 0,
            };
        }
        *cursor = IndexCursor { next, done: true };
        Ok(count)
    }
}

/// Pass `len` bytes at `at` to `sink` in chunks of the workspace.
fn copy_range(
    file: &File,
    mut at: u64,
    len: u64,
    posts: &mut [[u8; POST_BYTES]],
    control: Option<&Control<'_>>,
    mut sink: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let buf = posts.as_flattened_mut();
    let end = at + len;
    while at < end {
        check_cancelled(control)?;
        let used = (end - at).min(buf.len() as u64) as usize;
        read_at(file, at, &mut buf[..used], "Cannot read index file")?;
        sink(&buf[..used])?;
        at += used as u64;
    }
    Ok(())
}

fn validate_memory_limit(memory_limit: usize) -> Result<()> {
    if memory_limit != 0 && memory_limit < MIN_MEMORY_LIMIT {
        return Err(Error::limit(
            "Index memory limit must be 0 or at least 512 bytes",
        ));
    }
    Ok(())
}

impl Publication {
    /// Incrementally build the disk-backed publication index (`exr_publication_index_build`).
    pub fn index_build(
        &self,
        memory_limit: usize,
        max_parts: usize,
        control: Option<&Control<'_>>,
    ) -> Result<IndexStats> {
        validate_memory_limit(memory_limit)?;
        check_cancelled(control)?;
        let mut slot = self
            .pub_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let index = match slot.as_mut() {
            Some(index) => index,
            None => slot.insert(PublicationIndex::new(self.parts().len(), memory_limit)?),
        };
        index.explicit_limit = memory_limit;
        index.resize()?;
        index.build(self, max_parts, control)?;
        Ok(index.stats())
    }

    /// Return current publication index statistics (`exr_publication_index_info`).
    pub fn index_info(&self) -> IndexStats {
        let slot = self
            .pub_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match slot.as_ref() {
            Some(idx) => idx.stats(),
            None => IndexStats {
                total_parts: self.parts().len(),
                ..IndexStats::default()
            },
        }
    }

    /// Search the publication index, indexing missing parts when the search reaches them
    /// (`exr_publication_index_search`).
    pub fn index_search(
        &self,
        needle: &str,
        flags: u32,
        cursor: &mut IndexCursor,
        max_results: usize,
        control: Option<&Control<'_>>,
        visit: impl FnMut(SearchResult) -> Result<bool>,
    ) -> Result<usize> {
        self.search_index_query(
            Query::new(needle, flags, false),
            cursor,
            max_results,
            control,
            visit,
        )
    }

    /// Search with the C SDK's block-local CJK posting semantics. With ignored
    /// diacritics, a query consisting only of CJK scalars uses fixed byte offsets
    /// until the next scalar would be in a later posting block.
    pub fn index_search_sdk(
        &self,
        needle: &str,
        flags: u32,
        cursor: &mut IndexCursor,
        max_results: usize,
        control: Option<&Control<'_>>,
        visit: impl FnMut(SearchResult) -> Result<bool>,
    ) -> Result<usize> {
        self.search_index_query(
            Query::new(needle, flags, true),
            cursor,
            max_results,
            control,
            visit,
        )
    }

    fn search_index_query(
        &self,
        query: Result<Query<'_>>,
        cursor: &mut IndexCursor,
        max_results: usize,
        control: Option<&Control<'_>>,
        visit: impl FnMut(SearchResult) -> Result<bool>,
    ) -> Result<usize> {
        if cursor.next.part > self.parts().len() {
            return Err(Error::argument("Index cursor part out of range"));
        }
        let query = query?;
        if cursor.done {
            return Ok(0);
        }
        check_cancelled(control)?;

        let mut slot = self
            .pub_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let index = match slot.as_mut() {
            Some(index) => index,
            None => slot.insert(PublicationIndex::new(self.parts().len(), 0)?),
        };
        index.search(self, &query, cursor, max_results, control, visit)
    }

    /// Save the current (complete or partial) index to `path` (`exr_publication_index_save`).
    pub fn index_save(
        &self,
        path: impl AsRef<Path>,
        revision: &str,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let mut slot = self
            .pub_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.as_mut()
            .ok_or_else(|| Error::argument("Publication has no index to save"))?
            .save(self.parts(), path.as_ref(), revision, control)
    }

    /// Load and validate a persisted index from `path` (`exr_publication_index_load`).
    ///
    /// Text-only files of earlier Rust releases get their postings during the load.
    /// Failures leave any previously loaded index intact.
    pub fn index_load(
        &self,
        path: impl AsRef<Path>,
        revision: &str,
        memory_limit: usize,
        control: Option<&Control<'_>>,
    ) -> Result<IndexStats> {
        let loaded =
            PublicationIndex::load(self.parts(), path.as_ref(), revision, memory_limit, control)?;
        let stats = loaded.stats();
        let mut slot = self
            .pub_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(loaded);
        Ok(stats)
    }
}
