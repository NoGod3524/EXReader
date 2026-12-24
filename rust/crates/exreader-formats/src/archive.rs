// SPDX-License-Identifier: MIT

//! Bounded ZIP container reading and writing helpers protecting against
//! zip bombs, oversized headers, encryption, and central/local header mismatch.

use std::io::{Cursor, Read};

use exreader_core::document::{MAX_RESOURCE_BYTES, ResourceLoader};
use exreader_core::error::{Error, Limits, Result};
use zip::ZipArchive;

/// Maximum ZIP member count accepted across EPUB/DOCX/FBZ containers.
pub const MAX_ZIP_MEMBERS: usize = 10_000;

/// Open a bounded read-only ZIP archive from memory bytes.
pub fn open_zip(data: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>> {
    let archive = ZipArchive::new(Cursor::new(data))
        .map_err(|err| Error::format(format!("Invalid ZIP container: {err}")))?;
    if archive.len() > MAX_ZIP_MEMBERS {
        return Err(Error::limit("Too many ZIP members"));
    }
    Ok(archive)
}

/// Read one named ZIP member strictly bounded by `member_limit` and `expanded_total`.
///
/// Uses `Read::take(limit + 1)` so a forged central-directory uncompressed size
/// cannot cause unbounded memory allocation or decompression bombs.
pub fn read_zip_member(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    member_limit: usize,
    expanded_total: &mut usize,
    total_limit: usize,
) -> Result<Vec<u8>> {
    let mut entry = archive
        .by_name(name)
        .map_err(|_| Error::format(format!("ZIP member missing: {name}")))?;
    if entry.encrypted() {
        return Err(Error::limit("ZIP member is encrypted"));
    }
    let remaining_total = total_limit.saturating_sub(*expanded_total);
    let effective_limit = member_limit.min(remaining_total);
    if entry.size() > member_limit as u64 || entry.size() > remaining_total as u64 {
        return Err(Error::limit(format!(
            "ZIP member exceeds extraction limit: {name}"
        )));
    }
    let cap = (entry.size() as usize)
        .min(effective_limit)
        .min(1024 * 1024);
    let mut out = Vec::with_capacity(cap);
    let read_cap = (effective_limit as u64).saturating_add(1);
    let n = entry
        .by_ref()
        .take(read_cap)
        .read_to_end(&mut out)
        .map_err(|err| Error::format(format!("ZIP member decompression failed ({name}): {err}")))?;
    if n > effective_limit {
        return Err(Error::limit(format!(
            "ZIP member exceeds extraction limit: {name}"
        )));
    }
    *expanded_total = expanded_total
        .checked_add(n)
        .ok_or_else(|| Error::limit("ZIP total extraction limit exceeded"))?;
    Ok(out)
}

/// Read one ZIP member by index strictly bounded by `member_limit` and `total_limit`.
pub fn read_zip_index(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    index: usize,
    member_limit: usize,
    expanded_total: &mut usize,
    total_limit: usize,
) -> Result<(String, Vec<u8>)> {
    let mut entry = archive
        .by_index(index)
        .map_err(|err| Error::format(format!("ZIP member read failed: {err}")))?;
    let name = entry.name().to_owned();
    if entry.encrypted() {
        return Err(Error::unsupported("ZIP member is encrypted"));
    }
    let remaining_total = total_limit.saturating_sub(*expanded_total);
    let effective_limit = member_limit.min(remaining_total);
    if entry.size() > member_limit as u64 || entry.size() > remaining_total as u64 {
        return Err(Error::limit(format!(
            "ZIP member exceeds extraction limit: {name}"
        )));
    }
    let cap = (entry.size() as usize)
        .min(effective_limit)
        .min(1024 * 1024);
    let mut out = Vec::with_capacity(cap);
    let read_cap = (effective_limit as u64).saturating_add(1);
    let n = entry
        .by_ref()
        .take(read_cap)
        .read_to_end(&mut out)
        .map_err(|err| Error::format(format!("ZIP member decompression failed ({name}): {err}")))?;
    if n > effective_limit {
        return Err(Error::limit(format!(
            "ZIP member exceeds extraction limit: {name}"
        )));
    }
    *expanded_total = expanded_total
        .checked_add(n)
        .ok_or_else(|| Error::limit("ZIP total extraction limit exceeded"))?;
    Ok((name, out))
}

/// Return `true` when `archive` contains a case-sensitive member named `name`.
pub fn has_zip_member(archive: &ZipArchive<Cursor<&[u8]>>, name: &str) -> bool {
    archive.index_for_name(name).is_some()
}

/// Reject duplicate member paths directly from the raw ZIP central directory.
///
/// Guards against parser differentials where a ZIP reader overwrites earlier
/// duplicate entries inside its lookup table.
pub fn reject_duplicate_zip_entries(data: &[u8]) -> Result<()> {
    const EOCD_SIG: &[u8; 4] = b"PK\x05\x06";
    const CD_SIG: &[u8; 4] = b"PK\x01\x02";
    if data.len() < 22 {
        return Err(Error::format("Invalid ZIP container"));
    }
    let search_start = data.len().saturating_sub(22 + 65_535);
    let mut eocd = None;
    let mut i = data.len() - 22;
    loop {
        if &data[i..i + 4] == EOCD_SIG {
            let comment_len = u16::from_le_bytes([data[i + 20], data[i + 21]]) as usize;
            if i + 22 + comment_len == data.len() {
                eocd = Some(i);
                break;
            }
        }
        if i == search_start {
            break;
        }
        i -= 1;
    }
    let Some(pos) = eocd else {
        return Ok(());
    };
    let entries = u16::from_le_bytes([data[pos + 10], data[pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        data[pos + 12],
        data[pos + 13],
        data[pos + 14],
        data[pos + 15],
    ]) as usize;
    let cd_off = u32::from_le_bytes([
        data[pos + 16],
        data[pos + 17],
        data[pos + 18],
        data[pos + 19],
    ]) as usize;
    // Skip ZIP64 sentinel records; ZipArchive handles their count/offset validation.
    if entries == usize::from(u16::MAX)
        || cd_off == u32::MAX as usize
        || cd_size == u32::MAX as usize
    {
        return Ok(());
    }
    if cd_off
        .checked_add(cd_size)
        .is_none_or(|end| end > data.len())
    {
        return Err(Error::format("Invalid ZIP central directory bounds"));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut cur = cd_off;
    let cd_end = cd_off + cd_size;
    for _ in 0..entries {
        if cur + 46 > cd_end || &data[cur..cur + 4] != CD_SIG {
            return Err(Error::format("Corrupt ZIP central directory entry"));
        }
        let name_len = u16::from_le_bytes([data[cur + 28], data[cur + 29]]) as usize;
        let extra_len = u16::from_le_bytes([data[cur + 30], data[cur + 31]]) as usize;
        let comment_len = u16::from_le_bytes([data[cur + 32], data[cur + 33]]) as usize;
        let name_start = cur + 46;
        let Some(next) = name_start
            .checked_add(name_len)
            .and_then(|v| v.checked_add(extra_len))
            .and_then(|v| v.checked_add(comment_len))
        else {
            return Err(Error::format("Corrupt ZIP central directory length"));
        };
        if next > cd_end {
            return Err(Error::format("Truncated ZIP central directory entry"));
        }
        let name = &data[name_start..name_start + name_len];
        if !seen.insert(name) {
            return Err(Error::format("Duplicate ZIP member path"));
        }
        cur = next;
    }
    Ok(())
}

/// Lazy resource loader backed by retained EPUB ZIP archive bytes.
pub struct ZipResourceLoader {
    archive: std::sync::Arc<Vec<u8>>,
}

impl ZipResourceLoader {
    /// Wrap shared archive bytes for bounded on-demand member reads.
    pub fn new(archive: std::sync::Arc<Vec<u8>>) -> Self {
        Self { archive }
    }
}

impl ResourceLoader for ZipResourceLoader {
    fn load_resource(&self, path: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let mut zip = open_zip(self.archive.as_slice())?;
        let mut total = 0usize;
        read_zip_member(
            &mut zip,
            path,
            max_bytes.min(MAX_RESOURCE_BYTES),
            &mut total,
            Limits::MAX_INPUT as usize,
        )
    }
}

/// Bounded zlib/deflate/gzip decompression helper.
pub fn read_bounded<R: Read>(mut reader: R, max_bytes: usize, label: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let cap = (max_bytes as u64).saturating_add(1);
    let n = reader
        .by_ref()
        .take(cap)
        .read_to_end(&mut out)
        .map_err(|err| Error::format(format!("Decompression failed ({label}): {err}")))?;
    if n > max_bytes {
        return Err(Error::limit(format!("{label} exceeds size limit")));
    }
    Ok(out)
}
