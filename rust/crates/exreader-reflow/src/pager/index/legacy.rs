// SPDX-License-Identifier: MIT

//! Reader for the text-only `EXRIDX01` files of earlier Rust releases.
//!
//! These files hold no postings. Loading one indexes its stored text, without
//! parsing the publication again. The next save writes the current format.
//!
//! Layout: magic, `u32` version, `u64` directory hash, `u32` revision length,
//! `u64` part count, indexed part count and text bytes, revision, part table,
//! texts, CRC-32 of all preceding bytes. Table positions count from the table.

use std::fs::File;

use exreader_core::error::{Control, Error, Limits, Result, Status, check_cancelled};

use super::text::{HASH_SEED, hash_bytes};
use super::{PartSource, PublicationIndex, copy_range, read_at};
use crate::pager::Part;

pub(super) const MAGIC: &[u8; 8] = b"EXRIDX01";
const VERSION: u32 = 1;
const HEADER_BYTES: usize = 48;
const RECORD_BYTES: usize = 32;
const CHECKSUM_BYTES: u64 = 4;
const PART_INDEXED: u32 = 1;
const PART_LINEAR: u32 = 2;

fn directory_hash(parts: &[Part]) -> u64 {
    let mix = |hash, bytes: &[u8]| hash_bytes(hash_bytes(hash, bytes), &[0xff]);
    let mut hash = mix(HASH_SEED, &(parts.len() as u64).to_le_bytes());
    for part in parts {
        hash = mix(hash, part.id.as_bytes());
        hash = mix(hash, part.path.as_bytes());
        hash = mix(hash, &[u8::from(part.linear)]);
    }
    hash
}

fn field_u32(raw: &[u8], at: usize) -> u32 {
    raw[at..]
        .first_chunk()
        .map_or(0, |b| u32::from_le_bytes(*b))
}

fn field_u64(raw: &[u8], at: usize) -> u64 {
    raw[at..]
        .first_chunk()
        .map_or(0, |b| u64::from_le_bytes(*b))
}

/// Index the texts of the legacy file `source`, which has `size` bytes.
pub(super) fn load(
    source: &File,
    size: u64,
    parts: &[Part],
    revision: &str,
    memory_limit: usize,
    control: Option<&Control<'_>>,
) -> Result<PublicationIndex> {
    let context = "Cannot read index file";
    let mut header = [0; HEADER_BYTES];
    read_at(source, 0, &mut header, context)?;
    if field_u32(&header, 8) != VERSION {
        return Err(Error::format("Unsupported publication index version"));
    }
    if field_u64(&header, 12) != directory_hash(parts) {
        return Err(Error::format(
            "Publication directory does not match saved index",
        ));
    }
    let indexed = field_u64(&header, 32);
    if u64::from(field_u32(&header, 20)) != revision.len() as u64
        || field_u64(&header, 24) != parts.len() as u64
        || indexed > parts.len() as u64
    {
        return Err(Error::format("Publication index metadata mismatch"));
    }
    let table = (HEADER_BYTES + revision.len()) as u64;
    let table_bytes = (parts.len() * RECORD_BYTES) as u64;
    if size < table + table_bytes + CHECKSUM_BYTES {
        return Err(Error::format("Truncated publication index payload"));
    }
    let body_end = size - CHECKSUM_BYTES;

    let mut index = PublicationIndex::new(parts.len(), memory_limit)?;
    let mut hasher = crc32fast::Hasher::new();
    copy_range(source, 0, body_end, &mut index.posts, control, |chunk| {
        hasher.update(chunk);
        Ok(())
    })?;
    let mut checksum = [0; CHECKSUM_BYTES as usize];
    read_at(source, body_end, &mut checksum, context)?;
    if u32::from_le_bytes(checksum) != hasher.finalize() {
        return Err(Error::format("Publication index checksum mismatch"));
    }
    let mut expected = revision.as_bytes();
    let revision_at = HEADER_BYTES as u64;
    let revision_bytes = revision.len() as u64;
    copy_range(
        source,
        revision_at,
        revision_bytes,
        &mut index.posts,
        control,
        |chunk| {
            expected = expected
                .strip_prefix(chunk)
                .ok_or_else(|| Error::format("Publication index revision mismatch"))?;
            Ok(())
        },
    )?;

    for (part, entry) in parts.iter().enumerate() {
        check_cancelled(control)?;
        let mut raw = [0; RECORD_BYTES];
        let record_at = table + (part * RECORD_BYTES) as u64;
        read_at(source, record_at, &mut raw, context)?;
        let (at, len) = (field_u64(&raw, 0), field_u64(&raw, 8));
        let flags = field_u32(&raw, 20);
        let is_indexed = (part as u64) < indexed;
        if (flags & PART_INDEXED != 0) != is_indexed
            || (is_indexed && (flags & PART_LINEAR != 0) != entry.linear)
        {
            return Err(Error::format("Corrupt publication index part flags"));
        }
        if !is_indexed {
            continue;
        }
        if at < table_bytes
            || at.checked_add(len).is_none_or(|end| end > body_end - table)
            || len > Limits::MAX_TEXT as u64
        {
            return Err(Error::format("Part record out of file bounds"));
        }
        if !entry.linear {
            index.indexed_parts += 1;
            continue;
        }
        let text = PartSource::File {
            file: source,
            at: table + at,
            len: len as usize,
        };
        index.append_part(&text, control).map_err(|e| {
            if e.status == Status::Encoding {
                Error::format("Publication index text is not UTF-8")
            } else {
                e
            }
        })?;
    }
    if index.text_bytes as u64 != field_u64(&header, 40) {
        return Err(Error::format("Publication index text length mismatch"));
    }
    Ok(index)
}
