// SPDX-License-Identifier: MIT

//! Immutable seekable byte sources matching `exr_source` and `exr_byte_source`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::error::{Control, Error, Limits, Result, check_cancelled};

/// Contiguous immutable font data. The owner can be a vector, a mapped file,
/// or an application-provided lease. Clones share both the bytes and lifetime.
#[derive(Clone)]
pub struct FontBytes(Arc<dyn AsRef<[u8]> + Send + Sync>);

impl FontBytes {
    /// The owner must expose the same immutable bytes throughout its lifetime.
    pub fn new(owner: Arc<dyn AsRef<[u8]> + Send + Sync>) -> Self {
        Self(owner)
    }

    /// Share the backing storage with a font loader.
    pub fn owner(&self) -> Arc<dyn AsRef<[u8]> + Send + Sync> {
        self.0.clone()
    }

    /// Read the whole font without materializing a separate buffer.
    pub fn as_slice(&self) -> &[u8] {
        self.0.as_ref().as_ref()
    }
}

impl std::ops::Deref for FontBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl std::fmt::Debug for FontBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontBytes")
            .field("len", &self.len())
            .finish()
    }
}

/// Immutable random-access byte source.
///
/// Implementations may return short positive reads; callers retry until the
/// requested range is filled. Returning `Ok(0)` before the advertised `size()`
/// is treated as an I/O error by [`read_exact_at`].
pub trait ByteSource: Send + Sync {
    /// Total length of the immutable stream in bytes.
    fn size(&self) -> u64;

    /// Read up to `buf.len()` bytes starting at `offset`.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize>;
}

impl<T: ByteSource + ?Sized> ByteSource for Arc<T> {
    fn size(&self) -> u64 {
        (**self).size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        (**self).read_at(offset, buf)
    }
}

/// Read the exact slice `[offset, offset + buf.len())`, retrying short reads.
pub fn read_exact_at(
    source: &dyn ByteSource,
    offset: u64,
    buf: &mut [u8],
    control: Option<&Control<'_>>,
) -> Result<()> {
    let end = offset
        .checked_add(buf.len() as u64)
        .ok_or_else(|| Error::io("Read offset overflow"))?;
    if end > source.size() {
        return Err(Error::io("Read extends past end of source"));
    }
    let mut done = 0usize;
    while done < buf.len() {
        check_cancelled(control)?;
        let n = source.read_at(offset + done as u64, &mut buf[done..])?;
        if n == 0 {
            return Err(Error::io("Unexpected EOF before advertised source size"));
        }
        if n > buf.len() - done {
            return Err(Error::io("Source returned more bytes than requested"));
        }
        done += n;
    }
    Ok(())
}

/// Read an entire [`ByteSource`] into memory, enforcing `max_bytes`.
pub fn read_all_limited(
    source: &dyn ByteSource,
    max_bytes: u64,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    check_cancelled(control)?;
    let size = source.size();
    if size > max_bytes {
        return Err(Error::limit(format!(
            "Input size {size} bytes exceeds limit of {max_bytes} bytes"
        )));
    }
    let len =
        usize::try_from(size).map_err(|_| Error::limit("Input size exceeds addressable memory"))?;
    let mut out = vec![0u8; len];
    if len > 0 {
        read_exact_at(source, 0, &mut out, control)?;
    }
    Ok(out)
}

/// Read a file on disk into memory, enforcing `max_bytes`.
pub fn read_file_limited(path: impl AsRef<Path>, max_bytes: u64) -> Result<Vec<u8>> {
    let source = FileSource::open_with_limit(path, max_bytes)?;
    read_all_limited(&source, max_bytes, None)
}

/// In-memory [`ByteSource`] backed by a shared immutable byte slice.
#[derive(Debug, Clone)]
pub struct MemorySource {
    data: Arc<[u8]>,
}

impl MemorySource {
    /// Wrap an owned `Vec<u8>` without copying.
    pub fn from_vec(data: Vec<u8>) -> Self {
        Self {
            data: Arc::from(data),
        }
    }

    /// Copy a borrowed slice into a new shared memory source.
    pub fn copy_from_slice(data: &[u8]) -> Self {
        Self {
            data: Arc::from(data),
        }
    }

    /// Borrow the underlying slice.
    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }
}

impl ByteSource for MemorySource {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let Ok(start) = usize::try_from(offset) else {
            return Ok(0);
        };
        if start >= self.data.len() {
            return Ok(0);
        }
        let avail = self.data.len() - start;
        let count = avail.min(buf.len());
        buf[..count].copy_from_slice(&self.data[start..start + count]);
        Ok(count)
    }
}

/// File-backed [`ByteSource`] matching `src/source.c`.
#[derive(Debug, Clone)]
pub struct FileSource {
    file: Arc<Mutex<File>>,
    size: u64,
}

impl FileSource {
    /// Open a file using the default `Limits::MAX_INPUT` byte limit.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_limit(path, Limits::MAX_INPUT)
    }

    /// Open a file enforcing an explicit maximum byte limit.
    pub fn open_with_limit(path: impl AsRef<Path>, max_bytes: u64) -> Result<Self> {
        let mut file = File::open(path.as_ref())
            .map_err(|err| Error::io(format!("Cannot open file: {err}")))?;
        let size = file
            .seek(SeekFrom::End(0))
            .map_err(|err| Error::io(format!("Cannot size file: {err}")))?;
        if size > max_bytes {
            return Err(Error::limit(format!(
                "File size {size} bytes exceeds limit of {max_bytes} bytes"
            )));
        }
        Ok(Self {
            file: Arc::new(Mutex::new(file)),
            size,
        })
    }
}

impl ByteSource for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        if offset > i64::MAX as u64 {
            return Err(Error::io("File offset exceeds i64::MAX"));
        }
        let mut file = self
            .file
            .lock()
            .map_err(|_| Error::io("File source lock poisoned"))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|err| Error::io(format!("Seek failed: {err}")))?;
        file.read(buf)
            .map_err(|err| Error::io(format!("Read failed: {err}")))
    }
}

struct CacheEntry {
    bytes: Vec<u8>,
    last_used: u64,
}

struct CacheState {
    clock: u64,
    bytes_used: usize,
    entries: HashMap<u64, CacheEntry>,
}

/// Bounded chunk cache over any [`ByteSource`], matching `exr_byte_source`.
pub struct CachedByteSource<S: ByteSource> {
    inner: S,
    chunk_size: usize,
    cache_budget: usize,
    cache: Mutex<CacheState>,
}

impl<S: ByteSource> CachedByteSource<S> {
    /// Wrap `inner` with default 64 KiB chunks and 4 MiB cache budget.
    pub fn with_defaults(inner: S) -> Self {
        Self::new(
            inner,
            Limits::DEFAULT_SOURCE_CHUNK_SIZE,
            Limits::DEFAULT_SOURCE_CACHE_BUDGET,
        )
    }

    /// Wrap `inner` with custom chunk size and cache budget (`0` selects defaults).
    pub fn new(inner: S, chunk_size: usize, cache_budget: usize) -> Self {
        let chunk_size = if chunk_size == 0 {
            Limits::DEFAULT_SOURCE_CHUNK_SIZE
        } else {
            chunk_size
        };
        let cache_budget = if cache_budget == 0 {
            Limits::DEFAULT_SOURCE_CACHE_BUDGET
        } else {
            cache_budget
        };
        Self {
            inner,
            chunk_size,
            cache_budget,
            cache: Mutex::new(CacheState {
                clock: 0,
                bytes_used: 0,
                entries: HashMap::new(),
            }),
        }
    }

    /// Current bytes held inside the chunk cache.
    pub fn cached_bytes(&self) -> usize {
        self.cache.lock().map_or(0, |c| c.bytes_used)
    }

    /// Chunk size in bytes.
    pub fn chunk_size(&self) -> usize {
        self.chunk_size
    }

    /// Cache budget in bytes.
    pub fn cache_budget(&self) -> usize {
        self.cache_budget
    }

    fn fetch_chunk(&self, chunk_index: u64) -> Result<Vec<u8>> {
        let start = chunk_index
            .checked_mul(self.chunk_size as u64)
            .ok_or_else(|| Error::io("Chunk offset overflow"))?;
        let size = self.inner.size();
        if start >= size {
            return Ok(Vec::new());
        }
        let len = (size - start).min(self.chunk_size as u64) as usize;
        let mut buf = vec![0u8; len];
        read_exact_at(&self.inner, start, &mut buf, None)?;
        Ok(buf)
    }
}

impl<S: ByteSource> ByteSource for CachedByteSource<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let size = self.inner.size();
        if offset >= size || buf.is_empty() {
            return Ok(0);
        }
        if self.chunk_size > self.cache_budget {
            return self.inner.read_at(offset, buf);
        }
        let chunk_sz = self.chunk_size as u64;
        let max_len = (size - offset).min(buf.len() as u64) as usize;
        let mut copied = 0usize;
        while copied < max_len {
            let abs = offset + copied as u64;
            let chunk_index = abs / chunk_sz;
            let in_chunk = (abs % chunk_sz) as usize;

            {
                let mut cache = self
                    .cache
                    .lock()
                    .map_err(|_| Error::io("Cache lock poisoned"))?;
                let next_clock = cache.clock + 1;
                if let Some(entry) = cache.entries.get_mut(&chunk_index) {
                    entry.last_used = next_clock;
                    let avail = entry.bytes.len().saturating_sub(in_chunk);
                    let take = avail.min(max_len - copied);
                    buf[copied..copied + take]
                        .copy_from_slice(&entry.bytes[in_chunk..in_chunk + take]);
                    cache.clock = next_clock;
                    copied += take;
                    continue;
                }
            }

            let fetched = self.fetch_chunk(chunk_index)?;
            let avail = fetched.len().saturating_sub(in_chunk);
            if avail == 0 {
                return Err(Error::io("Unexpected EOF in cached source"));
            }
            let take = avail.min(max_len - copied);
            buf[copied..copied + take].copy_from_slice(&fetched[in_chunk..in_chunk + take]);
            copied += take;

            let mut cache = self
                .cache
                .lock()
                .map_err(|_| Error::io("Cache lock poisoned"))?;
            if !cache.entries.contains_key(&chunk_index) {
                let needed = fetched.len();
                while cache.bytes_used + needed > self.cache_budget && !cache.entries.is_empty() {
                    let oldest_key = cache
                        .entries
                        .iter()
                        .min_by_key(|(_, entry)| entry.last_used)
                        .map(|(&k, _)| k);
                    if let Some(key) = oldest_key
                        && let Some(evicted) = cache.entries.remove(&key)
                    {
                        cache.bytes_used = cache.bytes_used.saturating_sub(evicted.bytes.len());
                    } else {
                        break;
                    }
                }
                cache.clock += 1;
                let stamp = cache.clock;
                cache.bytes_used += needed;
                cache.entries.insert(
                    chunk_index,
                    CacheEntry {
                        bytes: fetched,
                        last_used: stamp,
                    },
                );
            }
        }
        Ok(copied)
    }
}
