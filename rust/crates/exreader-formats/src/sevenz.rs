// SPDX-License-Identifier: MIT

//! Bounded pure-Rust 7z listing and extraction backed by `sevenz-rust2`.
//!
//! Mirrors `include/exr/formats.h` (`exr_sevenz_*`) semantics:
//! - at most 10,000 entries, four coders per folder, 2,048-byte UTF-8 paths;
//! - default 128 MiB unpack limit and 16 MiB header limit;
//! - Copy, LZMA, LZMA2, and Delta coder chains, including solid blocks and
//!   encoded headers;
//! - traversal, absolute, drive, ADS, dot-segment, control-character, anti-item,
//!   encrypted, and invalid-UTF-16 names are rejected at open;
//! - extraction is bounded by `max_unpack_size` and the optional [`Control`].

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled, poll_control};
use exreader_core::source::{
    ByteSource, FileSource, MemorySource, read_all_limited, read_exact_at,
};
use sevenz_rust2::{Archive, BlockDecoder, Password};

mod implicit;

/// Maximum number of entries accepted by [`SevenZArchive`] (`SEVENZ_ITEMS`).
pub const MAX_SEVENZ_ENTRIES: usize = 10_000;
/// Maximum number of coders in one 7z folder (`SEVENZ_CODERS`).
pub const MAX_SEVENZ_CODERS: usize = 4;
/// Maximum UTF-8 byte length of a 7z entry name.
pub const MAX_SEVENZ_NAME_BYTES: usize = 2_048;
/// Default maximum unpacked size of one folder (128 MiB).
pub const DEFAULT_MAX_UNPACK_SIZE: usize = 128 * 1024 * 1024;
/// Default maximum packed or decoded header size (16 MiB).
pub const DEFAULT_MAX_HEADER_SIZE: usize = 16 * 1024 * 1024;

/// Options controlling 7z parsing and extraction (`exr_sevenz_options`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SevenZOptions {
    /// Maximum packed input and each decoded stage/folder in bytes.
    pub max_unpack_size: usize,
    /// Maximum packed or decoded header size in bytes.
    pub max_header_size: usize,
}

impl Default for SevenZOptions {
    fn default() -> Self {
        Self {
            max_unpack_size: DEFAULT_MAX_UNPACK_SIZE,
            max_header_size: DEFAULT_MAX_HEADER_SIZE,
        }
    }
}

/// One directory entry inside a 7z archive (`exr_sevenz_entry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SevenZEntry {
    /// Normalized UTF-8 path with `/` separators.
    pub path: String,
    /// Uncompressed size in bytes (`0` for directories).
    pub size: u64,
    /// Whether this entry is a directory.
    pub is_directory: bool,
}

/// Opened read-only 7z archive with validated metadata.
#[derive(Clone)]
pub struct SevenZArchive {
    source: Arc<dyn ByteSource>,
    cache: Arc<Mutex<Option<SolidBlock>>>,
    archive: Archive,
    entries: Vec<SevenZEntry>,
    options: SevenZOptions,
}

const SOLID_CACHE_BYTES: u64 = 8 * 1024 * 1024;

struct SolidBlock {
    first: usize,
    members: Vec<Vec<u8>>,
}

/// Exact random-access adapter. Its stored error preserves cancellation and
/// source I/O status through the decoder's own nested error conversions.
struct ArchiveSource<'a> {
    input: &'a dyn ByteSource,
    position: u64,
    control: Option<&'a Control<'a>>,
    failure: Option<Error>,
}

impl Read for ArchiveSource<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let remaining = self.input.size().saturating_sub(self.position);
        let count = remaining.min(dst.len() as u64) as usize;
        if count == 0 {
            return Ok(0);
        }
        if let Err(e) = read_exact_at(self.input, self.position, &mut dst[..count], self.control) {
            self.failure = Some(e);
            return Err(io::Error::other("7Z source read failed"));
        }
        self.position += count as u64;
        Ok(count)
    }
}
impl Seek for ArchiveSource<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let requested = match pos {
            SeekFrom::Start(v) => Some(v),
            SeekFrom::Current(d) => self.position.checked_add_signed(d),
            SeekFrom::End(d) => self.input.size().checked_add_signed(d),
        };
        self.position = requested
            .filter(|&v| v <= self.input.size())
            .ok_or_else(|| io::Error::other("Invalid 7Z seek"))?;
        Ok(self.position)
    }
}

impl std::fmt::Debug for SevenZArchive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SevenZArchive")
            .field("entries", &self.entries.len())
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

fn read_varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let first = *bytes.get(*at)?;
    *at += 1;
    let mut mask = 0x80u16;
    let mut value = 0u64;
    for i in 0..8 {
        if (u16::from(first) & mask) == 0 {
            return Some(value | (u64::from(first & (mask as u8).wrapping_sub(1)) << (8 * i)));
        }
        let next = u64::from(*bytes.get(*at)?);
        *at += 1;
        value |= next << (8 * i);
        mask >>= 1;
    }
    Some(value)
}

fn map_error(err: sevenz_rust2::Error) -> Error {
    use sevenz_rust2::Error as E;
    let message = err.to_string();
    match err {
        E::MaxMemLimited { .. }
        | E::EntryLimitExceeded { .. }
        | E::TotalSizeLimitExceeded { .. } => Error::limit("7Z resource limit exceeded"),
        E::Unsupported(message) => Error::unsupported(format!("Unsupported 7Z feature: {message}")),
        E::UnsupportedCompressionMethod(message) => {
            Error::unsupported(format!("Unsupported 7Z coder method: {message}"))
        }
        E::UnsupportedVersion { .. } | E::PasswordRequired | E::MaybeBadPassword(_) => {
            Error::unsupported(format!("Unsupported 7Z feature: {message}"))
        }
        E::ExternalUnsupported => Error::unsupported("External 7Z metadata is unsupported"),
        E::BadSignature(_) | E::NextHeaderCrcMismatch | E::ChecksumVerificationFailed => {
            Error::format(format!("Invalid 7Z archive: {message}"))
        }
        _ if message.contains("invalid UTF-16") || message.contains("UTF-16") => {
            Error::encoding("7Z entry name is invalid UTF-16")
        }
        _ if message.contains("Additional streams unsupported")
            || message.contains("Alternative methods are unsupported")
            || message.contains("kStartPos") =>
        {
            Error::unsupported(format!("Unsupported 7Z feature: {message}"))
        }
        _ => Error::format(format!("Invalid or truncated 7Z archive: {message}")),
    }
}

fn validate_coder(coder: &sevenz_rust2::Coder) -> Result<()> {
    let id = coder.encoder_method_id();
    let known = matches!(id, [0x00 | 0x21 | 0x03] | [0x03, 0x01, 0x01]);
    if !known {
        return Err(Error::unsupported(format!(
            "Unsupported 7Z coder method: {id:02x?}"
        )));
    }
    if coder.num_in_streams() != 1 || coder.num_out_streams() != 1 {
        return Err(Error::unsupported("Unsupported multi-input 7Z coder"));
    }
    let props = coder.properties();
    if id == [0x03, 0x01, 0x01] && (props.len() != 5 || props[0] >= 225) {
        return Err(Error::format("Invalid 7Z LZMA coder properties"));
    }
    if id == [0x21] && (props.len() != 1 || props[0] > 40) {
        return Err(Error::format("Invalid 7Z LZMA2 coder properties"));
    }
    if id == [0x03] && props.len() != 1 {
        return Err(Error::format("Invalid 7Z Delta coder properties"));
    }
    Ok(())
}

fn safe_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.starts_with('/') || raw.starts_with('\\') {
        return None;
    }
    let mut normalized = String::with_capacity(raw.len());
    let mut component = String::new();
    for ch in raw.chars() {
        if matches!(ch, '/' | '\\') {
            if component.is_empty() || component == "." || component == ".." {
                return None;
            }
            if !normalized.is_empty() {
                normalized.push('/');
            }
            normalized.push_str(&component);
            component.clear();
        } else {
            if ch == ':' || ch < '\u{20}' {
                return None;
            }
            component.push(ch);
        }
    }
    if component.is_empty() || component == "." || component == ".." {
        return None;
    }
    if !normalized.is_empty() {
        normalized.push('/');
    }
    normalized.push_str(&component);
    Some(normalized)
}

impl SevenZArchive {
    /// Open a 7z archive from a file path with default limits.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_options(path, SevenZOptions::default())
    }

    /// Open a 7z archive from a file path with explicit limits.
    pub fn open_with_options(path: impl AsRef<Path>, options: SevenZOptions) -> Result<Self> {
        let source = FileSource::open_with_limit(path, u64::MAX)?;
        Self::open_shared_with_options(Arc::new(source), options, None)
    }

    /// Open a 7z archive from a seekable [`ByteSource`] with default limits (`exr_sevenz_open_source`).
    pub fn open_source(source: &dyn ByteSource, control: Option<&Control<'_>>) -> Result<Self> {
        Self::open_source_with_options(source, SevenZOptions::default(), control)
    }

    /// Open a 7z archive from a seekable [`ByteSource`] with explicit limits (`exr_sevenz_open_source`).
    pub fn open_source_with_options(
        source: &dyn ByteSource,
        options: SevenZOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        if options.max_unpack_size == 0 || options.max_header_size == 0 {
            return Err(Error::argument("Invalid 7Z open request"));
        }
        // The borrowed source need not outlive this call. Retain a snapshot.
        let bytes = read_all_limited(source, Limits::MAX_INPUT, control)?;
        Self::open_shared_with_options(Arc::new(MemorySource::from_vec(bytes)), options, control)
    }

    /// Open a 7z archive from memory bytes with default limits.
    pub fn open_memory(data: &[u8]) -> Result<Self> {
        Self::open_memory_with_options(data, SevenZOptions::default())
    }

    /// Open a 7z archive from memory bytes with explicit limits.
    ///
    /// Only headers are decoded; compressed body data is not read until
    /// [`Self::extract`] is called.
    pub fn open_memory_with_options(data: &[u8], options: SevenZOptions) -> Result<Self> {
        if options.max_unpack_size == 0 || options.max_header_size == 0 {
            return Err(Error::argument("Invalid 7Z open request"));
        }
        if data.len() > Limits::MAX_INPUT as usize {
            // The C file entry accepts large files, but in-memory sources are
            // bounded by the SDK input ceiling.
            return Err(Error::limit("7Z input exceeds 128 MiB"));
        }
        Self::open_shared_with_options(Arc::new(MemorySource::copy_from_slice(data)), options, None)
    }

    /// Open an immutable shared source without reading packed body blocks.
    /// The reader holds the source until the last archive clone is dropped.
    pub fn open_shared_with_options(
        source: Arc<dyn ByteSource>,
        options: SevenZOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        if options.max_unpack_size == 0 || options.max_header_size == 0 {
            return Err(Error::argument("Invalid 7Z open request"));
        }
        check_cancelled(control)?;
        let length = source.size();
        if length < 32 {
            return Err(Error::format("Truncated 7Z signature"));
        }
        let mut data = [0u8; 32];
        read_exact_at(&source, 0, &mut data, control)?;
        if data[..6] != [b'7', b'z', 0xbc, 0xaf, 0x27, 0x1c] {
            return Err(Error::format("Invalid 7Z signature"));
        }
        if data[6] != 0 {
            return Err(Error::unsupported("Unsupported 7Z major version"));
        }
        let start_crc = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
        if crc32fast::hash(&data[12..32]) != start_crc {
            return Err(Error::format("Invalid 7Z start-header CRC"));
        }
        let offset = u64::from_le_bytes(data[12..20].try_into().expect("8 bytes"));
        let size = u64::from_le_bytes(data[20..28].try_into().expect("8 bytes"));
        if offset > length - 32 || size > length - 32 - offset {
            return Err(Error::format("7Z next header outside source"));
        }
        if size > options.max_header_size as u64 {
            return Err(Error::limit("7Z header exceeds limit"));
        }
        // The decoder verifies the complete next-header CRC. Only inspect
        // the FilesInfo prefix here, without duplicating the full allocation.
        let mut prefix = [0u8; 11];
        let header = &mut prefix[..size.min(11) as usize];
        read_exact_at(&source, 32 + offset, header, control)?;
        // Enforce the entry budget before sevenz-rust2 allocates metadata for a
        // raw header that directly starts FilesInfo.
        if header.len() >= 3 && header[0] == 0x01 && header[1] == 0x05 {
            let mut at = 2;
            if let Some(count) = read_varint(header, &mut at)
                && count > MAX_SEVENZ_ENTRIES as u64
            {
                return Err(Error::limit("7Z exceeds 10000 entries"));
            }
        }
        let header_mem_kb = options.max_header_size.div_ceil(1024).max(1);
        let mut cursor = ArchiveSource {
            input: source.as_ref(),
            position: 0,
            control,
            failure: None,
        };
        let archive =
            match Archive::read_with_memory_limit(&mut cursor, &Password::empty(), header_mem_kb) {
                Ok(archive) => archive,
                Err(sevenz_rust2::Error::Other(message))
                    if cursor.failure.is_none()
                        && header.first() == Some(&1)
                        && message
                            == "Archive contains file with streams but no subStreamsInfo" =>
                {
                    implicit::read(
                        source.as_ref(),
                        control,
                        &data,
                        offset,
                        size as usize,
                        header_mem_kb,
                    )?
                }
                Err(err) => return Err(cursor.failure.take().unwrap_or_else(|| map_error(err))),
            };
        check_cancelled(control)?;
        if archive.files.len() > MAX_SEVENZ_ENTRIES {
            return Err(Error::limit("7Z exceeds 10000 entries"));
        }
        if archive.blocks.len() > MAX_SEVENZ_ENTRIES {
            return Err(Error::limit("7Z exceeds 10000 blocks"));
        }
        for block in &archive.blocks {
            if block.coders.len() > MAX_SEVENZ_CODERS {
                return Err(Error::unsupported("7Z block exceeds four coders"));
            }
            for coder in &block.coders {
                validate_coder(coder)?;
            }
        }
        let mut entries = Vec::with_capacity(archive.files.len());
        for (index, file) in archive.files.iter().enumerate() {
            if file.is_anti_item {
                return Err(Error::unsupported("7Z anti-items are unsupported"));
            }
            if archive.is_file_encrypted(index) {
                return Err(Error::unsupported("Encrypted 7Z entries are unsupported"));
            }
            if file.name.len() > MAX_SEVENZ_NAME_BYTES {
                return Err(Error::limit("7Z entry path exceeds 2048 bytes"));
            }
            let path = safe_path(&file.name)
                .ok_or_else(|| Error::format(format!("Unsafe 7Z entry path: {}", file.name)))?;
            entries.push(SevenZEntry {
                path,
                size: if file.is_directory { 0 } else { file.size },
                is_directory: file.is_directory,
            });
        }
        Ok(Self {
            source,
            cache: Arc::new(Mutex::new(None)),
            archive,
            entries,
            options,
        })
    }

    /// Borrow the validated entry directory (`exr_sevenz_entries`).
    pub fn entries(&self) -> &[SevenZEntry] {
        &self.entries
    }

    /// Number of entries in the archive.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the archive has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Extract one entry by zero-based index (`exr_sevenz_extract`).
    ///
    /// Directory indexes return [`Status::Argument`]. Solid blocks are decoded
    /// in full so the whole block must fit within `max_unpack_size`.
    pub fn extract(&self, index: usize, control: Option<&Control<'_>>) -> Result<Vec<u8>> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| Error::argument("Invalid 7Z file index"))?;
        if entry.is_directory {
            return Err(Error::argument("Invalid 7Z file index or output"));
        }
        check_cancelled(control)?;
        let file = &self.archive.files[index];
        if !file.has_stream {
            return Ok(Vec::new());
        }
        if file.size > self.options.max_unpack_size as u64 {
            return Err(Error::limit("7Z member exceeds byte limit"));
        }
        // Validate folder and coder output budgets before decoding.
        if let Some(Some(block_index)) = self.archive.stream_map.file_block_index.get(index)
            && let Some(block) = self.archive.blocks.get(*block_index)
        {
            if block.get_unpack_size() > self.options.max_unpack_size as u64 {
                return Err(Error::limit("7Z unpacked block exceeds limit"));
            }
            for coder_index in 0..block.coders.len() {
                if block.get_unpack_size_at_index(coder_index) > self.options.max_unpack_size as u64
                {
                    return Err(Error::limit("7Z unpacked block exceeds limit"));
                }
            }
            let first = self
                .archive
                .stream_map
                .block_first_pack_stream_index()
                .get(*block_index)
                .copied()
                .unwrap_or(usize::MAX);
            let next = self
                .archive
                .stream_map
                .block_first_pack_stream_index()
                .get(*block_index + 1)
                .copied()
                .unwrap_or(self.archive.pack_sizes().len());
            if first <= next && next <= self.archive.pack_sizes().len() {
                let packed: u64 = self.archive.pack_sizes()[first..next]
                    .iter()
                    .try_fold(0u64, |acc, &n| acc.checked_add(n))
                    .ok_or_else(|| Error::limit("7Z packed block exceeds limit"))?;
                if packed > self.options.max_unpack_size as u64 {
                    return Err(Error::limit("7Z packed block exceeds limit"));
                }
            }
        }
        let memory_kb = self
            .options
            .max_unpack_size
            .div_ceil(1024)
            .clamp(1024, usize::MAX / 1024);
        let block_index = self
            .archive
            .stream_map
            .file_block_index
            .get(index)
            .copied()
            .flatten()
            .ok_or_else(|| Error::format("Missing 7Z block mapping"))?;
        let block = self
            .archive
            .blocks
            .get(block_index)
            .ok_or_else(|| Error::format("Invalid 7Z block mapping"))?;
        let first = *self
            .archive
            .stream_map
            .block_first_file_index
            .get(block_index)
            .ok_or_else(|| Error::format("Missing 7Z block start"))?;
        let relative = index
            .checked_sub(first)
            .ok_or_else(|| Error::format("Invalid 7Z member index"))?;
        {
            let cache = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(c) = cache.as_ref()
                && c.first == first
                && let Some(data) = c.members.get(relative)
            {
                return Ok(data.clone());
            }
        }
        let mut source = ArchiveSource {
            input: self.source.as_ref(),
            position: 0,
            control,
            failure: None,
        };
        let password = Password::empty();
        let decoder = BlockDecoder::new_with_memory_limit(
            1,
            memory_kb,
            block_index,
            &self.archive,
            &password,
            &mut source,
        );
        let keep = block.get_unpack_size() <= SOLID_CACHE_BYTES && decoder.entry_count() > 1;
        let mut members = Vec::new();
        let mut output = None;
        let mut failure = None;
        let mut current = first;
        let mut buf = vec![0u8; 64 * 1024];
        let mut remaining = block.get_unpack_size();
        // Drain and verify every entry of this one block. For large blocks only
        // the requested member is retained, with bounded scratch for siblings.
        let result = decoder.for_each_entries(&mut |entry, stream| {
            let retain = keep || current == index;
            if entry.size > remaining {
                failure = Some(Error::format("Invalid 7Z block member length"));
                return Ok(false);
            }
            let mut bytes = Vec::new();
            if retain && bytes.try_reserve_exact(entry.size as usize).is_err() {
                failure = Some(Error::limit(
                    "7Z member allocation exceeds available memory",
                ));
                return Ok(false);
            }
            let mut received = 0_u64;
            loop {
                if let Err(e) = check_cancelled(control) {
                    failure = Some(e);
                    return Ok(false);
                }
                let n = stream.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                received = received.saturating_add(n as u64);
                if received > entry.size {
                    failure = Some(Error::format("Unexpected surplus 7Z output"));
                    return Ok(false);
                }
                if retain {
                    bytes.extend_from_slice(&buf[..n]);
                }
            }
            if received != entry.size {
                failure = Some(Error::format("Short 7Z member"));
                return Ok(false);
            }
            remaining -= received;
            if keep {
                members.push(bytes);
            } else if retain {
                output = Some(bytes);
            }
            current += 1;
            Ok(true)
        });
        if let Some(e) = failure.or(source.failure) {
            return Err(e);
        }
        result.map_err(map_error)?;
        check_cancelled(control)?;
        if keep {
            output = members.get(relative).cloned();
            *self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(SolidBlock { first, members });
        }
        output.ok_or_else(|| Error::format("7Z member was not present in decoded block"))
    }

    /// Extract the first entry whose normalized path equals `path`.
    pub fn extract_by_path(&self, path: &str, control: Option<&Control<'_>>) -> Result<Vec<u8>> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.path == path && !entry.is_directory)
            .ok_or_else(|| Error::format(format!("7Z member missing: {path}")))?;
        self.extract(index, control)
    }

    /// Extract entry `index` and write it to the explicit caller-supplied path.
    ///
    /// The destination is never derived from the archive entry name.
    pub fn extract_to_path(
        &self,
        index: usize,
        destination: impl AsRef<Path>,
        control: Option<&Control<'_>>,
    ) -> Result<usize> {
        poll_control(control, exreader_core::error::Stage::Read, 0, 1)?;
        let data = self.extract(index, control)?;
        std::fs::write(destination, &data)
            .map_err(|err| Error::io(format!("Cannot write extracted 7Z member: {err}")))?;
        poll_control(control, exreader_core::error::Stage::Read, 1, 1)?;
        Ok(data.len())
    }
}
