// SPDX-License-Identifier: MIT

//! Bounded ZIP container reading and writing helpers protecting against
//! zip bombs, oversized headers, encryption, and central/local header mismatch.

use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::Arc;

use exreader_core::document::{MAX_RESOURCE_BYTES, ResourceLoader};
use exreader_core::error::{Error, Limits, Result};
use exreader_core::source::{ByteSource, read_exact_at};
use zip::ZipArchive;

use crate::lcp::LcpContext;

/// Maximum ZIP member count accepted across EPUB/DOCX/FBZ containers.
pub const MAX_ZIP_MEMBERS: usize = 10_000;

/// Open a bounded read-only ZIP archive from memory bytes.
pub fn open_zip(data: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>> {
    open_zip_reader(Cursor::new(data))
}

/// Open a bounded read-only ZIP archive from any seekable reader.
pub fn open_zip_reader<R: Read + Seek>(reader: R) -> Result<ZipArchive<R>> {
    let archive = ZipArchive::new(reader)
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
    read_zip_member_reader(archive, name, member_limit, expanded_total, total_limit)
}

/// Read one named ZIP member from any seekable reader with strict bounds.
pub fn read_zip_member_reader<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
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
pub fn has_zip_member<R: Read + Seek>(archive: &ZipArchive<R>, name: &str) -> bool {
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

/// Seekable `Read + Seek` adapter over an immutable [`ByteSource`] retrying short reads.
pub struct ByteSourceReader {
    source: Arc<dyn ByteSource>,
    pos: u64,
}

impl ByteSourceReader {
    /// Wrap a shared [`ByteSource`] positioned at offset `0`.
    pub fn new(source: Arc<dyn ByteSource>) -> Self {
        Self { source, pos: 0 }
    }
}

impl Read for ByteSourceReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let size = self.source.size();
        if self.pos >= size || buf.is_empty() {
            return Ok(0);
        }
        let avail = (size - self.pos).min(buf.len() as u64) as usize;
        read_exact_at(self.source.as_ref(), self.pos, &mut buf[..avail], None)
            .map_err(|err| std::io::Error::other(err.message))?;
        self.pos += avail as u64;
        Ok(avail)
    }
}

impl Seek for ByteSourceReader {
    fn seek(&mut self, style: SeekFrom) -> std::io::Result<u64> {
        let size = self.source.size();
        let next = match style {
            SeekFrom::Start(off) => Some(off),
            SeekFrom::End(delta) => size.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        }
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "Seek out of bounds")
        })?;
        self.pos = next;
        Ok(next)
    }
}

enum ArchiveBacking {
    Memory(Arc<Vec<u8>>),
    Source(Arc<dyn ByteSource>),
}

/// Lazy resource loader backed by retained EPUB ZIP archive bytes or a
/// [`ByteSource`], with optional in-memory LCP resource decryption.
pub struct ZipResourceLoader {
    backing: ArchiveBacking,
    lcp: Option<Arc<LcpContext>>,
}

impl ZipResourceLoader {
    /// Wrap shared archive bytes for bounded on-demand member reads.
    pub fn new(archive: Arc<Vec<u8>>) -> Self {
        Self {
            backing: ArchiveBacking::Memory(archive),
            lcp: None,
        }
    }

    /// Wrap shared archive bytes with an active LCP decryption context.
    pub fn new_with_lcp(archive: Arc<Vec<u8>>, lcp: Option<Arc<LcpContext>>) -> Self {
        Self {
            backing: ArchiveBacking::Memory(archive),
            lcp,
        }
    }

    /// Wrap a seekable [`ByteSource`] with an optional LCP decryption context.
    pub fn from_source(source: Arc<dyn ByteSource>, lcp: Option<Arc<LcpContext>>) -> Self {
        Self {
            backing: ArchiveBacking::Source(source),
            lcp,
        }
    }
}

impl ResourceLoader for ZipResourceLoader {
    fn load_resource(&self, path: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let cap = max_bytes.min(MAX_RESOURCE_BYTES);
        let read_limit = if self.lcp.as_ref().is_some_and(|c| c.has_resource(path)) {
            cap.saturating_add(32).min(Limits::MAX_INPUT as usize)
        } else {
            cap
        };
        let mut total = 0usize;
        let mut bytes = match &self.backing {
            ArchiveBacking::Memory(archive) => {
                let mut zip = open_zip(archive.as_slice())?;
                read_zip_member_reader(
                    &mut zip,
                    path,
                    read_limit,
                    &mut total,
                    Limits::MAX_INPUT as usize,
                )?
            }
            ArchiveBacking::Source(source) => {
                let mut zip = open_zip_reader(ByteSourceReader::new(Arc::clone(source)))?;
                read_zip_member_reader(
                    &mut zip,
                    path,
                    read_limit,
                    &mut total,
                    Limits::MAX_INPUT as usize,
                )?
            }
        };
        if let Some(lcp) = &self.lcp {
            lcp.decode_resource(path, &mut bytes)?;
        }
        if bytes.len() > cap {
            use zeroize::Zeroize as _;
            bytes.zeroize();
            return Err(Error::limit(format!(
                "ZIP member exceeds extraction limit: {path}"
            )));
        }
        Ok(bytes)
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
