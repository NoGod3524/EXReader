// SPDX-License-Identifier: MIT

//! Bounded ZIP container reading and writing helpers protecting against
//! zip bombs, oversized headers, encryption, and central/local header mismatch.

use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::Arc;

use exreader_core::document::{MAX_RESOURCE_BYTES, ResourceLoader};
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::source::{ByteSource, read_exact_at};
use zip::ZipArchive;

use crate::lcp::LcpContext;

/// Maximum ZIP member count accepted across EPUB/DOCX/FBZ containers.
pub const MAX_ZIP_MEMBERS: usize = 10_000;

fn zip_failure(err: &zip::result::ZipError, label: &str) -> Error {
    if let zip::result::ZipError::Io(io) = err {
        if let Some(original) = io.get_ref().and_then(|e| e.downcast_ref::<Error>()) {
            return original.clone();
        }
        if io.kind() == std::io::ErrorKind::Other {
            return Error::io(err.to_string());
        }
    }
    Error::format(format!("{label}: {err}"))
}

/// Open a bounded read-only ZIP archive from memory bytes.
pub fn open_zip(data: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>> {
    open_zip_reader(Cursor::new(data))
}

/// Open a bounded read-only ZIP archive from any seekable reader.
pub fn open_zip_reader<R: Read + Seek>(reader: R) -> Result<ZipArchive<R>> {
    let archive =
        ZipArchive::new(reader).map_err(|err| zip_failure(&err, "Invalid ZIP container"))?;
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
        .map_err(|e| zip_failure(&e, &format!("ZIP member missing: {name}")))?;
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
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::Other {
                Error::io(err.to_string())
            } else {
                Error::format(format!("ZIP member decompression failed ({name}): {err}"))
            }
        })?;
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
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::Other {
                Error::io(err.to_string())
            } else {
                Error::format(format!("ZIP member decompression failed ({name}): {err}"))
            }
        })?;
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
            .map_err(std::io::Error::other)?;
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

/// Shared compressed archive backing used by lazy EPUB indexes and loaders.
#[derive(Clone)]
pub(crate) enum ArchiveBacking {
    /// Compressed archive held once in memory.
    Memory(Arc<Vec<u8>>),
    /// Immutable seekable host or file byte source.
    Source(Arc<dyn ByteSource>),
}

impl ArchiveBacking {
    pub(crate) fn size(&self) -> u64 {
        match self {
            Self::Memory(data) => data.len() as u64,
            Self::Source(source) => source.size(),
        }
    }

    pub(crate) fn open_zip(&self) -> Result<ZipArchive<BackingReader>> {
        open_zip_reader(BackingReader::new(self.clone()))
    }
}

/// Host callbacks may be slow, so small directory and header reads share blocks.
const SOURCE_BLOCK: usize = 4096;

pub(crate) struct BackingReader {
    backing: ArchiveBacking,
    pos: u64,
    /// Last aligned block read from a host source, with its offset.
    block: (u64, Vec<u8>),
}

/// A clone rereads the source, so a retained directory never hides later
/// host failures behind bytes buffered while indexing.
impl Clone for BackingReader {
    fn clone(&self) -> Self {
        Self {
            pos: self.pos,
            ..Self::new(self.backing.clone())
        }
    }
}

impl BackingReader {
    fn new(backing: ArchiveBacking) -> Self {
        Self {
            backing,
            pos: 0,
            block: (0, Vec::new()),
        }
    }

    /// Serve a short read from the aligned block that contains the position.
    fn read_block(&mut self, source: &dyn ByteSource, buf: &mut [u8]) -> Result<usize> {
        let start = self.pos - self.pos % SOURCE_BLOCK as u64;
        if self.block.0 != start || self.block.1.is_empty() {
            let len = (source.size() - start).min(SOURCE_BLOCK as u64) as usize;
            let mut bytes = vec![0; len];
            read_exact_at(source, start, &mut bytes, None)?;
            self.block = (start, bytes);
        }
        let bytes = &self.block.1[(self.pos - start) as usize..];
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }
}

impl Read for BackingReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let size = self.backing.size();
        if self.pos >= size || buf.is_empty() {
            return Ok(0);
        }
        let want = (size - self.pos).min(buf.len() as u64) as usize;
        let n = match &self.backing {
            ArchiveBacking::Memory(data) => {
                let at = self.pos as usize;
                buf[..want].copy_from_slice(&data[at..at + want]);
                want
            }
            ArchiveBacking::Source(source) if want >= SOURCE_BLOCK => {
                read_exact_at(&**source, self.pos, &mut buf[..want], None)
                    .map_err(std::io::Error::other)?;
                want
            }
            ArchiveBacking::Source(source) => {
                let source = Arc::clone(source);
                self.read_block(&*source, &mut buf[..want])
                    .map_err(std::io::Error::other)?
            }
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for BackingReader {
    fn seek(&mut self, style: SeekFrom) -> std::io::Result<u64> {
        let size = self.backing.size();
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

struct LimitedReader {
    backing: ArchiveBacking,
    pos: u64,
    remaining: u64,
}

impl Read for LimitedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = (self.remaining.min(buf.len() as u64)) as usize;
        let n = match &self.backing {
            ArchiveBacking::Memory(data) => {
                let at = usize::try_from(self.pos).map_err(std::io::Error::other)?;
                if at >= data.len() {
                    0
                } else {
                    let take = want.min(data.len() - at);
                    buf[..take].copy_from_slice(&data[at..at + take]);
                    take
                }
            }
            ArchiveBacking::Source(source) => source
                .read_at(self.pos, &mut buf[..want])
                .map_err(std::io::Error::other)?,
        };
        if n == 0 || n > want {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "Source ended before compressed member extent",
            ));
        }
        self.remaining -= n as u64;
        self.pos += n as u64;
        Ok(n)
    }
}

/// Streaming reader for one stored or deflated ZIP member with CRC/size
/// validation at EOF and bounded per-call reads.
pub(crate) struct ZipMemberReader {
    inner: Box<dyn Read>,
    expected_size: u64,
    expected_crc: u32,
    hasher: crc32fast::Hasher,
    produced: u64,
    member_limit: usize,
    finished: bool,
}

impl ZipMemberReader {
    pub(crate) fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.finished || buf.is_empty() {
            return Ok(0);
        }
        let remaining_declared = self.expected_size.saturating_sub(self.produced);
        let max = (remaining_declared + 1).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..max]).map_err(|err| {
            if let Some(original) = err.get_ref().and_then(|e| e.downcast_ref::<Error>()) {
                return original.clone();
            }
            if err.kind() == std::io::ErrorKind::InvalidData {
                Error::format(format!("ZIP member stream is corrupt: {err}"))
            } else {
                Error::io(format!("ZIP member stream read failed: {err}"))
            }
        })?;
        if n == 0 {
            if self.produced != self.expected_size {
                return Err(Error::format(
                    "ZIP member decompressed size does not match central directory",
                ));
            }
            if self.hasher.clone().finalize() != self.expected_crc {
                return Err(Error::format("ZIP member CRC-32 mismatch"));
            }
            self.finished = true;
            return Ok(0);
        }
        self.hasher.update(&buf[..n]);
        self.produced += n as u64;
        if self.produced as usize > self.member_limit {
            return Err(Error::limit("ZIP member exceeds streaming limit"));
        }
        if self.produced > self.expected_size {
            return Err(Error::format(
                "ZIP member exceeds declared uncompressed size",
            ));
        }
        Ok(n)
    }
}

impl ArchiveBacking {
    /// Open a bounded streaming reader over one stored/deflated ZIP member.
    pub(crate) fn open_member(
        &self,
        mut archive: ZipArchive<BackingReader>,
        path: &str,
        member_limit: usize,
    ) -> Result<ZipMemberReader> {
        let info = {
            let entry = archive.by_name(path).map_err(|e| {
                zip_failure(&e, &format!("Streaming chapter member is missing: {path}"))
            })?;
            if entry.encrypted() {
                return Err(Error::limit("ZIP member is encrypted"));
            }
            let expected_size = entry.size();
            if expected_size > member_limit as u64 || expected_size > Limits::MAX_INPUT {
                return Err(Error::limit(format!(
                    "Streaming chapter member exceeds limit: {path}"
                )));
            }
            (
                entry.header_start(),
                entry.compressed_size(),
                expected_size,
                entry.crc32(),
                entry.compression(),
            )
        };
        let (header_start, compressed_size, expected_size, expected_crc, method) = info;
        let mut reader = BackingReader::new(self.clone());
        reader
            .seek(SeekFrom::Start(header_start))
            .map_err(|err| Error::format(format!("Invalid ZIP local header: {err}")))?;
        let mut header = [0u8; 30];
        reader
            .read_exact(&mut header)
            .map_err(|err| Error::io(format!("Cannot read ZIP local header: {err}")))?;
        if &header[..4] != b"PK\x03\x04" {
            return Err(Error::format("Invalid ZIP local header signature"));
        }
        let name_len = u64::from(u16::from_le_bytes([header[26], header[27]]));
        let extra_len = u64::from(u16::from_le_bytes([header[28], header[29]]));
        let mut local_name = vec![0u8; name_len as usize];
        reader
            .read_exact(&mut local_name)
            .map_err(|err| Error::io(format!("Cannot read ZIP local filename: {err}")))?;
        if local_name != path.as_bytes() {
            return Err(Error::format("ZIP local filename does not match directory"));
        }
        let data_start = header_start
            .checked_add(30)
            .and_then(|v| v.checked_add(name_len))
            .and_then(|v| v.checked_add(extra_len))
            .ok_or_else(|| Error::format("ZIP data offset overflow"))?;
        if data_start
            .checked_add(compressed_size)
            .is_none_or(|end| end > self.size())
        {
            return Err(Error::format("ZIP member exceeds source extent"));
        }
        let limited = LimitedReader {
            backing: self.clone(),
            pos: data_start,
            remaining: compressed_size,
        };
        let inner: Box<dyn Read> = match method {
            zip::CompressionMethod::Stored => Box::new(limited),
            zip::CompressionMethod::Deflated => {
                Box::new(flate2::read::DeflateDecoder::new(limited))
            }
            other => {
                return Err(Error::unsupported(format!(
                    "Unsupported streaming ZIP compression method: {other:?}"
                )));
            }
        };
        Ok(ZipMemberReader {
            inner,
            expected_size,
            expected_crc,
            hasher: crc32fast::Hasher::new(),
            produced: 0,
            member_limit,
            finished: false,
        })
    }
}

/// Stream a ZIP member in 32 KiB chunks with short-read retry and CRC validation.
///
/// The sink is only called with nonempty data chunks. Callers invoke any final
/// completion callback only after this function returns `Ok(())`, which occurs
/// after the ZIP reader reached EOF and verified the entry CRC-32.
pub(crate) fn stream_zip_member_reader<R: Read + Seek, F>(
    archive: &mut ZipArchive<R>,
    path: &str,
    member_limit: usize,
    total_limit: usize,
    expanded_total: &mut usize,
    control: Option<&Control<'_>>,
    mut sink: F,
) -> Result<()>
where
    F: FnMut(&[u8]) -> Result<()>,
{
    check_cancelled(control)?;
    let remaining_total = total_limit.saturating_sub(*expanded_total);
    let mut entry = archive
        .by_name(path)
        .map_err(|_| Error::format(format!("ZIP member missing: {path}")))?;
    if entry.encrypted() {
        return Err(Error::limit("ZIP member is encrypted"));
    }
    let declared = usize::try_from(entry.size())
        .map_err(|_| Error::limit(format!("ZIP member exceeds extraction limit: {path}")))?;
    if declared > member_limit || declared > remaining_total {
        return Err(Error::limit(format!(
            "ZIP member exceeds extraction limit: {path}"
        )));
    }
    let mut buf = vec![0u8; 32 * 1024];
    let mut total = 0usize;
    loop {
        check_cancelled(control)?;
        let n = entry.read(&mut buf).map_err(|err| {
            Error::format(format!("ZIP member decompression failed ({path}): {err}"))
        })?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n)
            .ok_or_else(|| Error::limit("ZIP total extraction limit exceeded"))?;
        if total > member_limit || total > remaining_total {
            return Err(Error::limit(format!(
                "ZIP member exceeds extraction limit: {path}"
            )));
        }
        sink(&buf[..n])?;
    }
    *expanded_total = expanded_total
        .checked_add(total)
        .ok_or_else(|| Error::limit("ZIP total extraction limit exceeded"))?;
    Ok(())
}

/// Lazy resource loader backed by retained EPUB ZIP archive bytes or a
/// [`ByteSource`], with optional in-memory LCP resource decryption.
#[derive(Clone)]
pub struct ZipResourceLoader {
    backing: ArchiveBacking,
    directory: Option<ZipArchive<BackingReader>>,
    lcp: Option<Arc<LcpContext>>,
}

impl ZipResourceLoader {
    pub(crate) fn indexed(
        backing: ArchiveBacking,
        directory: ZipArchive<BackingReader>,
        lcp: Option<Arc<LcpContext>>,
    ) -> Self {
        Self {
            backing,
            directory: Some(directory),
            lcp,
        }
    }
    /// Wrap shared archive bytes for bounded on-demand member reads.
    pub fn new(archive: Arc<Vec<u8>>) -> Self {
        Self {
            backing: ArchiveBacking::Memory(archive),
            directory: None,
            lcp: None,
        }
    }

    /// Wrap shared archive bytes with an active LCP decryption context.
    pub fn new_with_lcp(archive: Arc<Vec<u8>>, lcp: Option<Arc<LcpContext>>) -> Self {
        Self {
            backing: ArchiveBacking::Memory(archive),
            directory: None,
            lcp,
        }
    }

    /// Wrap a seekable [`ByteSource`] with an optional LCP decryption context.
    pub fn from_source(source: Arc<dyn ByteSource>, lcp: Option<Arc<LcpContext>>) -> Self {
        Self {
            backing: ArchiveBacking::Source(source),
            directory: None,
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
        let mut archive = if let Some(directory) = &self.directory {
            directory.clone()
        } else {
            self.backing.open_zip()?
        };
        let mut bytes = read_zip_member_reader(
            &mut archive,
            path,
            read_limit,
            &mut total,
            Limits::MAX_INPUT as usize,
        )?;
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
