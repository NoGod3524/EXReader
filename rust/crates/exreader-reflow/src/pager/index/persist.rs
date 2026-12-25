// SPDX-License-Identifier: MIT

//! Saving and validated loading of the index format shared with the C engine.

use std::fs::File;
use std::path::Path;

use exreader_core::error::{Control, Error, Limits, Result, Status, check_cancelled};

use super::filter::{FeatureChain, PageKeys};
use super::query::BlockHead;
use super::text::{HASH_SEED, TextWindow, Tokens, hash_bytes};
use super::{
    HEADER_BYTES, MAX_BLOCK_POSTS, POST_BYTES, PartRecord, Post, PublicationIndex, copy_range,
    decode_post, decode_values, encode_values, legacy, read_at, validate_memory_limit, write_at,
};
use crate::pager::Part;

const MAGIC: &[u8; 8] = b"EXRIDX1\0";

fn revision_hash(revision: &str) -> u64 {
    hash_bytes(HASH_SEED, revision.as_bytes())
}

/// Identity of the publication directory: part count, IDs, paths and linearity.
fn directory_hash(parts: &[Part]) -> u64 {
    let mut hash = hash_bytes(HASH_SEED, &(parts.len() as u64).to_le_bytes());
    for part in parts {
        for text in [&part.id, &part.path] {
            hash = hash_bytes(hash_bytes(hash, text.as_bytes()), &[0]);
        }
        hash = hash_bytes(hash, &u64::from(part.linear).to_le_bytes());
    }
    hash
}

fn damaged(detail: &str) -> Error {
    Error::format(format!("Publication index is damaged: {detail}"))
}

/// Order-independent contribution of one posting to the checksum of its block.
fn post_sum((key, offset): Post) -> u64 {
    let mixed = (key ^ offset.rotate_left(32)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (mixed ^ (mixed >> 29)).wrapping_mul(0xbf58_476d_1ce4_e5b9)
}

impl PublicationIndex {
    pub(super) fn save(
        &mut self,
        parts: &[Part],
        path: &Path,
        revision: &str,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if revision.is_empty() {
            return Err(Error::argument("Index revision is empty"));
        }
        check_cancelled(control)?;
        self.resize()?;
        // Hash first: until then a failure leaves an existing file untouched.
        let body = self.disk_bytes - HEADER_BYTES as u64;
        let mut hash = HASH_SEED;
        let start = HEADER_BYTES as u64;
        copy_range(&self.file, start, body, &mut self.posts, control, |chunk| {
            hash = hash_bytes(hash, chunk);
            Ok(())
        })?;
        let values = [
            u64::from_le_bytes(*MAGIC),
            revision_hash(revision),
            directory_hash(parts),
            self.total_parts as u64,
            self.indexed_parts as u64,
            self.text_bytes as u64,
            self.disk_bytes,
            hash,
        ];
        let mut header = [0; HEADER_BYTES];
        encode_values(&values, &mut header);
        let out = File::create(path)
            .map_err(|e| Error::io(format!("Failed to create index file: {e}")))?;
        write_at(&out, 0, &header, "Cannot save index")?;
        let mut at = start;
        copy_range(&self.file, start, body, &mut self.posts, control, |chunk| {
            write_at(&out, at, chunk, "Cannot save index")?;
            at += chunk.len() as u64;
            Ok(())
        })
    }

    pub(super) fn load(
        parts: &[Part],
        path: &Path,
        revision: &str,
        memory_limit: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        if revision.is_empty() {
            return Err(Error::argument("Index revision is empty"));
        }
        validate_memory_limit(memory_limit)?;
        check_cancelled(control)?;
        let source =
            File::open(path).map_err(|e| Error::io(format!("Failed to open index file: {e}")))?;
        let size = source
            .metadata()
            .map_err(|e| Error::io(format!("Failed to stat index file: {e}")))?
            .len();
        if size < HEADER_BYTES as u64 {
            return Err(Error::format("Truncated publication index file"));
        }
        let mut header = [0; HEADER_BYTES];
        read_at(&source, 0, &mut header, "Cannot read index header")?;
        if header.starts_with(legacy::MAGIC) {
            return legacy::load(&source, size, parts, revision, memory_limit, control);
        }
        if !header.starts_with(MAGIC) {
            return Err(Error::format("Invalid publication index magic"));
        }
        let [
            _,
            revision_id,
            directory_id,
            total,
            indexed,
            text_bytes,
            bytes,
            content,
        ] = decode_values(&header);
        if revision_id != revision_hash(revision) {
            return Err(Error::format("Publication index revision mismatch"));
        }
        if directory_id != directory_hash(parts) || total != parts.len() as u64 {
            return Err(Error::format(
                "Publication directory does not match saved index",
            ));
        }
        let table_end = PartRecord::position(parts.len());
        if indexed > total || bytes != size || bytes < table_end || text_bytes > bytes - table_end {
            return Err(damaged("inconsistent header"));
        }

        // Work on a private copy, so that later changes of the file have no effect.
        let mut index = Self::new(parts.len(), memory_limit)?;
        index.indexed_parts = indexed as usize;
        index.text_bytes = text_bytes as usize;
        index.disk_bytes = bytes;
        index.resize()?;
        let mut at = HEADER_BYTES as u64;
        let mut hash = HASH_SEED;
        let Self { file, posts, .. } = &mut index;
        copy_range(&source, at, bytes - at, posts, control, |chunk| {
            hash = hash_bytes(hash, chunk);
            write_at(file, at, chunk, "Failed to copy index")?;
            at += chunk.len() as u64;
            Ok(())
        })?;
        if hash != content {
            return Err(damaged("checksum mismatch"));
        }
        index.validate(parts, control).map_err(|e| {
            if e.status == Status::Encoding {
                damaged("text is not UTF-8")
            } else {
                e
            }
        })?;
        Ok(index)
    }

    /// Check all records and postings against the stored text and add the filters.
    fn validate(&mut self, parts: &[Part], control: Option<&Control<'_>>) -> Result<()> {
        let mut end = PartRecord::position(parts.len());
        let mut text_bytes = 0;
        for (index, part) in parts.iter().enumerate() {
            check_cancelled(control)?;
            let record = PartRecord::read(&self.file, index)?;
            if index >= self.indexed_parts || !part.linear {
                if record != PartRecord::default() {
                    return Err(damaged("unexpected part record"));
                }
                continue;
            }
            if record.text != end
                || record.len > Limits::MAX_TEXT as u64
                || record.blocks != end + record.len
                || record.end < record.blocks
                || record.end > self.disk_bytes
            {
                return Err(damaged("part record out of bounds"));
            }
            self.validate_part(record, control)?;
            text_bytes += record.len;
            end = record.end;
        }
        if end != self.disk_bytes || text_bytes != self.text_bytes as u64 {
            return Err(damaged("size mismatch"));
        }
        Ok(())
    }

    fn validate_part(&mut self, record: PartRecord, control: Option<&Control<'_>>) -> Result<()> {
        let filter_budget = self.filter_budget();
        let len = record.len as usize;
        let mut tokens = Tokens::default();
        let mut chain = FeatureChain::default();
        let mut at = record.blocks;
        while at < record.end {
            let head = BlockHead::read(&self.file, at, record.end)?
                .filter(|h| h.count <= MAX_BLOCK_POSTS && h.lo == tokens.at && h.hi < len)
                .ok_or_else(|| damaged("invalid block header"))?;
            let (stored, pages) = self.sum_posts(&head, control)?;

            // The text determines the postings of the block.
            self.filters.begin(at, filter_budget);
            self.record_memory();
            let (mut sum, mut count) = (0_u64, 0);
            let mut text =
                TextWindow::new(&self.file, record.text, len, self.posts.as_flattened_mut());
            while tokens.at <= head.hi {
                let token = tokens
                    .next(&mut text, control)?
                    .ok_or_else(|| damaged("block exceeds text"))?;
                self.filters.add(&mut chain, token.ch, token.key);
                for key in [Some(token.key), token.word].into_iter().flatten() {
                    sum = sum.wrapping_add(post_sum((key, token.at as u64)));
                    count += 1;
                }
            }
            if (sum, count) != (stored, head.count) {
                return Err(damaged("postings do not match the text"));
            }
            self.filters.finish(head, pages);
            at = head.end;
        }
        if tokens.at != len {
            return Err(damaged("text without postings"));
        }
        Ok(())
    }

    /// Check the order of the postings. Return their combined checksum and page keys.
    fn sum_posts(
        &mut self,
        head: &BlockHead,
        control: Option<&Control<'_>>,
    ) -> Result<(u64, PageKeys)> {
        let mut sum = 0_u64;
        let mut pages = PageKeys::new();
        let mut index = 0;
        let mut previous = None;
        let bytes = (head.count * POST_BYTES) as u64;
        copy_range(
            &self.file,
            head.posts_at,
            bytes,
            &mut self.posts,
            control,
            |chunk| {
                for post in chunk.as_chunks().0.iter().map(decode_post) {
                    if previous.replace(post).is_some_and(|p| p >= post) {
                        return Err(damaged("postings out of order"));
                    }
                    sum = sum.wrapping_add(post_sum(post));
                    pages.add(index, post.0);
                    index += 1;
                }
                Ok(())
            },
        )?;
        Ok((sum, pages))
    }
}
