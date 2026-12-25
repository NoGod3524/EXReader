// SPDX-License-Identifier: MIT

//! Disk-backed bounded positional publication index (`exr_publication_index_*`).
//!
//! Normalized UTF-8 part texts spill to a private temporary file so memory stays
//! within the caller's budget (explicit `>= 512` bytes, or `max(512, 30% of
//! indexed text)` when `0`). Persistent files carry magic, version, directory
//! identity hash, revision string, bounds-checked part descriptors, and a
//! trailing CRC-32 checksum over the complete file.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};

use crate::layout::TextPosition;
use crate::pager::content::{
    check_whole_word_chars, fold_latin1_char, is_combining_diacritic, round_forward_utf8,
};
use crate::pager::{Part, Publication, SEARCH_CASE_SENSITIVE, SEARCH_WHOLE_WORD, SearchResult};

/// Ignore Latin-1 accents and combining marks `U+0300..=U+036F` (`EXR_INDEX_IGNORE_DIACRITICS`).
pub const INDEX_IGNORE_DIACRITICS: u32 = 4;

/// Minimum allowed explicit memory budget (`512` bytes).
const MIN_MEMORY_LIMIT: usize = 512;
/// Accounted fixed handle footprint included in `memory_bytes`.
const HANDLE_OVERHEAD: usize = 256;
/// Maximum size of the single streaming I/O buffer.
const MAX_IO_BUFFER: usize = 64 * 1024;
/// Minimum size of the single streaming I/O buffer.
const MIN_IO_BUFFER: usize = 64;
/// Maximum revision string length in bytes.
const MAX_REVISION_BYTES: usize = 65_536;

/// On-disk magic header.
const MAGIC: &[u8; 8] = b"EXRIDX01";
/// On-disk format version.
const FORMAT_VERSION: u32 = 1;
/// Fixed header size before the variable-length revision string.
const FIXED_HEADER_BYTES: usize = 8 + 4 + 8 + 4 + 8 + 8 + 8; // 48 bytes
/// Per-part record size on disk: offset(8) + len(8) + crc(4) + flags(4) + bloom(8) = 32 bytes.
const PART_RECORD_BYTES: usize = 32;
/// Part record flag: part has been indexed.
const PART_FLAG_INDEXED: u32 = 1;
/// Part record flag: part is in linear reading order.
const PART_FLAG_LINEAR: u32 = 2;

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

#[derive(Debug, Clone, Copy, Default)]
struct PartRecord {
    data_offset: u64,
    data_len: u64,
    data_crc32: u32,
    flags: u32,
    bloom: u64,
}

impl PartRecord {
    fn encode(self) -> [u8; PART_RECORD_BYTES] {
        let mut out = [0u8; PART_RECORD_BYTES];
        out[0..8].copy_from_slice(&self.data_offset.to_le_bytes());
        out[8..16].copy_from_slice(&self.data_len.to_le_bytes());
        out[16..20].copy_from_slice(&self.data_crc32.to_le_bytes());
        out[20..24].copy_from_slice(&self.flags.to_le_bytes());
        out[24..32].copy_from_slice(&self.bloom.to_le_bytes());
        out
    }

    fn decode(bytes: &[u8; PART_RECORD_BYTES]) -> Self {
        Self {
            data_offset: u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            data_len: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            data_crc32: u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            flags: u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
            bloom: u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
        }
    }
}

/// Strip Latin-1 diacritic while preserving case (ASCII/Latin-1 letters only).
fn strip_latin1_diacritic(ch: char) -> char {
    match ch {
        '\u{00C0}'..='\u{00C5}' => 'A',
        '\u{00C7}' => 'C',
        '\u{00C8}'..='\u{00CB}' => 'E',
        '\u{00CC}'..='\u{00CF}' => 'I',
        '\u{00D1}' => 'N',
        '\u{00D2}'..='\u{00D6}' => 'O',
        '\u{00D9}'..='\u{00DC}' => 'U',
        '\u{00DD}' => 'Y',
        '\u{00E0}'..='\u{00E5}' => 'a',
        '\u{00E7}' => 'c',
        '\u{00E8}'..='\u{00EB}' => 'e',
        '\u{00EC}'..='\u{00EF}' => 'i',
        '\u{00F1}' => 'n',
        '\u{00F2}'..='\u{00F6}' => 'o',
        '\u{00F9}'..='\u{00FC}' => 'u',
        '\u{00FD}' | '\u{00FF}' => 'y',
        other => other,
    }
}

fn normalize_char(ch: char, case_sensitive: bool, ignore_diacritics: bool) -> Option<char> {
    if ignore_diacritics && is_combining_diacritic(ch) {
        return None;
    }
    let mut c = ch;
    if ignore_diacritics {
        c = strip_latin1_diacritic(c);
    }
    if !case_sensitive {
        c = fold_latin1_char(c);
    }
    Some(c)
}

fn bloom_bit(ch: char) -> u64 {
    let base = fold_latin1_char(strip_latin1_diacritic(ch)) as u32;
    let h = base.wrapping_mul(0x9E37_79B1) >> 26;
    1u64 << (h & 63)
}

fn directory_hash(parts: &[Part]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mix = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x0100_0000_01b3_u64);
        }
        *h ^= 0xFF;
        *h = h.wrapping_mul(0x0100_0000_01b3_u64);
    };
    mix(&mut hash, &(parts.len() as u64).to_le_bytes());
    for p in parts {
        mix(&mut hash, p.id.as_bytes());
        mix(&mut hash, p.path.as_bytes());
        mix(&mut hash, &[u8::from(p.linear)]);
    }
    hash
}

fn build_lps(pattern: &[char]) -> Vec<usize> {
    let mut lps = vec![0usize; pattern.len()];
    let mut len = 0usize;
    let mut i = 1usize;
    while i < pattern.len() {
        if pattern[i] == pattern[len] {
            len += 1;
            lps[i] = len;
            i += 1;
        } else if len != 0 {
            len = lps[len - 1];
        } else {
            lps[i] = 0;
            i += 1;
        }
    }
    lps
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

/// Disk-backed bounded index owned lazily by a [`Publication`].
pub(crate) struct PublicationIndex {
    file: File,
    total_parts: usize,
    indexed_parts: usize,
    text_bytes: usize,
    explicit_limit: usize,
    disk_bytes: usize,
    peak_memory_bytes: usize,
    dir_hash: u64,
    buf: Vec<u8>,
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

impl PublicationIndex {
    fn table_offset() -> u64 {
        0
    }

    fn data_start(total_parts: usize) -> u64 {
        (total_parts * PART_RECORD_BYTES) as u64
    }

    fn new(parts: &[Part], memory_limit: usize) -> Result<Self> {
        validate_memory_limit(memory_limit)?;
        let file = create_backing_file()?;
        let total_parts = parts.len();
        let table_size = Self::data_start(total_parts);
        file.set_len(table_size)
            .map_err(|e| Error::io(format!("Failed to initialize index table: {e}")))?;
        let mut idx = Self {
            file,
            total_parts,
            indexed_parts: 0,
            text_bytes: 0,
            explicit_limit: memory_limit,
            disk_bytes: table_size as usize,
            peak_memory_bytes: HANDLE_OVERHEAD,
            dir_hash: directory_hash(parts),
            buf: Vec::new(),
        };
        idx.record_memory();
        Ok(idx)
    }

    fn effective_budget(&self) -> usize {
        if self.explicit_limit > 0 {
            self.explicit_limit
        } else {
            ((self.text_bytes as u128 * 30) / 100).max(MIN_MEMORY_LIMIT as u128) as usize
        }
    }

    fn target_buf_cap(&self) -> usize {
        let budget = self.effective_budget();
        budget
            .saturating_sub(HANDLE_OVERHEAD)
            .clamp(MIN_IO_BUFFER, MAX_IO_BUFFER)
    }

    fn ensure_buf(&mut self) {
        let cap = self.target_buf_cap();
        if self.buf.capacity() != cap {
            self.buf = Vec::with_capacity(cap);
        }
        self.buf.clear();
        self.record_memory();
    }

    fn release_buf(&mut self) {
        self.buf = Vec::new();
        self.record_memory();
    }

    fn memory_bytes(&self) -> usize {
        HANDLE_OVERHEAD + self.buf.capacity()
    }

    fn record_memory(&mut self) {
        let cur = self.memory_bytes();
        if cur > self.peak_memory_bytes {
            self.peak_memory_bytes = cur;
        }
    }

    pub(crate) fn stats(&self) -> IndexStats {
        IndexStats {
            text_bytes: self.text_bytes,
            memory_bytes: self.memory_bytes(),
            peak_memory_bytes: self.peak_memory_bytes,
            disk_bytes: self.disk_bytes,
            indexed_parts: self.indexed_parts,
            total_parts: self.total_parts,
            complete: self.indexed_parts >= self.total_parts,
        }
    }

    fn read_record(&mut self, part: usize) -> Result<PartRecord> {
        let off = Self::table_offset() + (part * PART_RECORD_BYTES) as u64;
        self.file
            .seek(SeekFrom::Start(off))
            .map_err(|e| Error::io(format!("Index seek failed: {e}")))?;
        let mut raw = [0u8; PART_RECORD_BYTES];
        self.file
            .read_exact(&mut raw)
            .map_err(|e| Error::io(format!("Index table read failed: {e}")))?;
        Ok(PartRecord::decode(&raw))
    }

    fn write_record(&mut self, part: usize, rec: PartRecord) -> Result<()> {
        let off = Self::table_offset() + (part * PART_RECORD_BYTES) as u64;
        self.file
            .seek(SeekFrom::Start(off))
            .map_err(|e| Error::io(format!("Index seek failed: {e}")))?;
        let raw = rec.encode();
        self.file
            .write_all(&raw)
            .map_err(|e| Error::io(format!("Index table write failed: {e}")))?;
        Ok(())
    }

    fn set_limit(&mut self, memory_limit: usize) -> Result<()> {
        validate_memory_limit(memory_limit)?;
        self.explicit_limit = memory_limit;
        if self.memory_bytes() > self.effective_budget() {
            self.release_buf();
        }
        Ok(())
    }

    fn build_steps(
        &mut self,
        publication: &Publication,
        max_parts: usize,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        self.ensure_buf();
        let limit = if max_parts == 0 {
            self.total_parts.saturating_sub(self.indexed_parts)
        } else {
            max_parts.min(self.total_parts.saturating_sub(self.indexed_parts))
        };

        for _ in 0..limit {
            if let Err(e) = check_cancelled(control) {
                self.release_buf();
                return Err(e);
            }
            let part = self.indexed_parts;
            let linear = publication.parts()[part].linear;
            if !linear {
                let rec = PartRecord {
                    data_offset: self.disk_bytes as u64,
                    data_len: 0,
                    data_crc32: 0,
                    flags: PART_FLAG_INDEXED,
                    bloom: 0,
                };
                self.write_record(part, rec)?;
                self.indexed_parts += 1;
                continue;
            }
            let cached_text = publication.try_cached_search_text(part);
            let loaded_doc;
            let text: &str = if let Some(ref s) = cached_text {
                s
            } else {
                loaded_doc = match publication.load_with_control(part, control) {
                    Ok(d) => d,
                    Err(e) => {
                        self.release_buf();
                        return Err(e);
                    }
                };
                loaded_doc.text()
            };
            let bytes = text.as_bytes();
            let start_offset = self.disk_bytes as u64;
            if let Err(e) = self.file.seek(SeekFrom::Start(start_offset)) {
                self.release_buf();
                return Err(Error::io(format!("Index append seek failed: {e}")));
            }
            let mut hasher = crc32fast::Hasher::new();
            let mut bloom = 0u64;
            let mut written = 0usize;
            let chunk_step = 4096usize;
            while written < bytes.len() {
                if let Err(e) = check_cancelled(control) {
                    let _ = self.file.set_len(start_offset);
                    self.release_buf();
                    return Err(e);
                }
                let mut end = (written + chunk_step).min(bytes.len());
                while end < bytes.len() && (bytes[end] & 0xC0) == 0x80 {
                    end += 1;
                }
                let slice = &bytes[written..end];
                if let Err(e) = self.file.write_all(slice) {
                    let _ = self.file.set_len(start_offset);
                    self.release_buf();
                    return Err(Error::io(format!("Index write failed: {e}")));
                }
                hasher.update(slice);
                if let Ok(s) = std::str::from_utf8(slice) {
                    for ch in s.chars() {
                        if !is_combining_diacritic(ch) {
                            bloom |= bloom_bit(ch);
                        }
                    }
                }
                written = end;
            }
            let rec = PartRecord {
                data_offset: start_offset,
                data_len: bytes.len() as u64,
                data_crc32: hasher.finalize(),
                flags: PART_FLAG_INDEXED | PART_FLAG_LINEAR,
                bloom,
            };
            if let Err(e) = self.write_record(part, rec) {
                let _ = self.file.set_len(start_offset);
                self.release_buf();
                return Err(e);
            }
            self.disk_bytes += bytes.len();
            self.text_bytes += bytes.len();
            self.indexed_parts += 1;
        }
        Ok(())
    }

    fn search(
        &mut self,
        needle: &str,
        flags: u32,
        cursor: &mut IndexCursor,
        max_results: usize,
        control: Option<&Control<'_>>,
        mut visit: impl FnMut(SearchResult) -> Result<bool>,
    ) -> Result<usize> {
        if needle.is_empty() || needle.len() > Limits::MAX_QUERY {
            return Err(Error::argument("Invalid search needle"));
        }
        if (flags & !(SEARCH_CASE_SENSITIVE | SEARCH_WHOLE_WORD | INDEX_IGNORE_DIACRITICS)) != 0 {
            return Err(Error::argument("Unknown index search flags"));
        }
        check_cancelled(control)?;

        let case_sensitive = (flags & SEARCH_CASE_SENSITIVE) != 0;
        let whole_word = (flags & SEARCH_WHOLE_WORD) != 0;
        let ignore_diacritics = (flags & INDEX_IGNORE_DIACRITICS) != 0;

        let norm_needle: Vec<char> = needle
            .chars()
            .filter_map(|c| normalize_char(c, case_sensitive, ignore_diacritics))
            .collect();
        if norm_needle.is_empty() {
            return Err(Error::argument("Normalized search needle is empty"));
        }
        if cursor.done {
            return Ok(0);
        }
        if cursor.next.part >= self.total_parts {
            if cursor.next.part == self.total_parts && cursor.next.offset == 0 {
                cursor.done = true;
                return Ok(0);
            }
            return Err(Error::argument("Index cursor part out of range"));
        }

        // Validate starting cursor offset before mutating caller's cursor.
        let start_rec = self.read_record(cursor.next.part)?;
        if cursor.next.offset as u64 > start_rec.data_len {
            return Err(Error::argument("Index cursor offset out of range"));
        }

        let mut needle_bloom = 0u64;
        for ch in needle.chars() {
            if !is_combining_diacritic(ch) {
                needle_bloom |= bloom_bit(ch);
            }
        }
        let lps = build_lps(&norm_needle);
        self.ensure_buf();

        let mut work_cursor = *cursor;
        let mut count = 0usize;

        for part in work_cursor.next.part..self.total_parts {
            check_cancelled(control)?;
            let rec = self.read_record(part)?;
            let start_off = if part == work_cursor.next.part {
                work_cursor.next.offset
            } else {
                0
            };
            if (rec.flags & PART_FLAG_LINEAR) == 0 || rec.data_len == 0 {
                work_cursor.next = TextPosition {
                    part: part + 1,
                    offset: 0,
                };
                continue;
            }
            if needle_bloom != 0 && (rec.bloom & needle_bloom) != needle_bloom {
                work_cursor.next = TextPosition {
                    part: part + 1,
                    offset: 0,
                };
                continue;
            }

            let part_len = rec.data_len as usize;
            if start_off >= part_len {
                work_cursor.next = TextPosition {
                    part: part + 1,
                    offset: 0,
                };
                continue;
            }

            let stopped = self.scan_part(
                part,
                rec.data_offset,
                part_len,
                start_off,
                &norm_needle,
                &lps,
                case_sensitive,
                whole_word,
                ignore_diacritics,
                max_results,
                control,
                &mut count,
                &mut work_cursor,
                &mut visit,
            )?;
            if stopped {
                *cursor = work_cursor;
                return Ok(count);
            }
            work_cursor.next = TextPosition {
                part: part + 1,
                offset: 0,
            };
        }

        work_cursor.next = TextPosition {
            part: self.total_parts,
            offset: 0,
        };
        work_cursor.done = true;
        *cursor = work_cursor;
        Ok(count)
    }

    #[allow(clippy::too_many_arguments)]
    fn scan_part(
        &mut self,
        part: usize,
        data_offset: u64,
        part_len: usize,
        raw_start: usize,
        norm_needle: &[char],
        lps: &[usize],
        case_sensitive: bool,
        whole_word: bool,
        ignore_diacritics: bool,
        max_results: usize,
        control: Option<&Control<'_>>,
        count: &mut usize,
        work_cursor: &mut IndexCursor,
        visit: &mut impl FnMut(SearchResult) -> Result<bool>,
    ) -> Result<bool> {
        let mut reader = PartCharStream::new(&mut self.file, &mut self.buf, data_offset, part_len);
        // Grab up to 4 bytes before `raw_start` to recover `prev_char` and round `raw_start`
        // forward if it landed inside a UTF-8 sequence.
        let (start_off, initial_prev) = reader.seek_rounded(raw_start)?;
        if start_off >= part_len {
            return Ok(false);
        }

        let m = norm_needle.len();
        // Ring of recent normalized characters: (byte_start, byte_end, raw_char, prev_raw_char)
        let mut ring: VecDeque<(usize, usize, char, Option<char>)> = VecDeque::with_capacity(m + 2);
        let mut last_raw_char = initial_prev;
        let mut kmp_state = 0usize;
        let mut next_item = reader.next_char(control)?;

        while let Some((ch_start, ch_end, raw_ch)) = next_item {
            next_item = reader.next_char(control)?;
            if let Some(nc) = normalize_char(raw_ch, case_sensitive, ignore_diacritics) {
                if ring.len() >= m {
                    ring.pop_front();
                }
                ring.push_back((ch_start, ch_end, raw_ch, last_raw_char));
                last_raw_char = Some(raw_ch);

                while kmp_state > 0 && norm_needle[kmp_state] != nc {
                    kmp_state = lps[kmp_state - 1];
                }
                if norm_needle[kmp_state] == nc {
                    kmp_state += 1;
                }
                if kmp_state == m {
                    // Absorb trailing combining diacritics when ignoring diacritics.
                    let mut match_end = ch_end;
                    let mut last_match_char = raw_ch;
                    if ignore_diacritics {
                        while let Some((_, te, tch)) = next_item {
                            if is_combining_diacritic(tch) {
                                match_end = te;
                                last_match_char = tch;
                                last_raw_char = Some(tch);
                                next_item = reader.next_char(control)?;
                            } else {
                                break;
                            }
                        }
                    }
                    let next_char = next_item.map(|(_, _, c)| c);
                    // Also check overlapping matches if KMP falls back.
                    loop {
                        let first_entry = ring[ring.len() - m];
                        let match_start = first_entry.0;
                        let first_char = first_entry.2;
                        let prev_char = first_entry.3;
                        let ok = !whole_word
                            || check_whole_word_chars(
                                prev_char,
                                first_char,
                                last_match_char,
                                next_char,
                            );
                        if ok {
                            check_cancelled(control)?;
                            let hit = SearchResult {
                                part,
                                offset: match_start,
                                length: match_end - match_start,
                            };
                            *count += 1;
                            work_cursor.next = TextPosition {
                                part,
                                offset: match_start + 1,
                            };
                            work_cursor.done = false;
                            let keep_going = visit(hit)?;
                            if !keep_going || (max_results > 0 && *count >= max_results) {
                                return Ok(true);
                            }
                        }
                        kmp_state = lps[kmp_state - 1];
                        if kmp_state < m {
                            break;
                        }
                    }
                }
            } else {
                // Skipped combining mark (under ignore_diacritics): updates last_raw_char.
                last_raw_char = Some(raw_ch);
            }
        }
        Ok(false)
    }

    fn save(&mut self, path: &Path, revision: &str, control: Option<&Control<'_>>) -> Result<()> {
        if revision.is_empty() || revision.len() > MAX_REVISION_BYTES {
            return Err(Error::argument("Index revision must be 1..65536 bytes"));
        }
        check_cancelled(control)?;
        self.ensure_buf();

        let mut out = File::create(path)
            .map_err(|e| Error::io(format!("Failed to create index file: {e}")))?;
        let mut hasher = crc32fast::Hasher::new();

        let mut header = [0u8; FIXED_HEADER_BYTES];
        header[0..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        header[12..20].copy_from_slice(&self.dir_hash.to_le_bytes());
        header[20..24].copy_from_slice(&(revision.len() as u32).to_le_bytes());
        header[24..32].copy_from_slice(&(self.total_parts as u64).to_le_bytes());
        header[32..40].copy_from_slice(&(self.indexed_parts as u64).to_le_bytes());
        header[40..48].copy_from_slice(&(self.text_bytes as u64).to_le_bytes());

        write_hashed(&mut out, &mut hasher, &header)?;
        write_hashed(&mut out, &mut hasher, revision.as_bytes())?;

        // Stream the entire backing temp file (part table + payloads) using our single buffer.
        self.file
            .seek(SeekFrom::Start(0))
            .map_err(|e| Error::io(format!("Index rewind failed: {e}")))?;
        let cap = self.buf.capacity().max(MIN_IO_BUFFER);
        let mut remaining = self.disk_bytes;
        while remaining > 0 {
            check_cancelled(control)?;
            let want = remaining.min(cap);
            self.buf.resize(want, 0);
            self.file
                .read_exact(&mut self.buf)
                .map_err(|e| Error::io(format!("Index read failed during save: {e}")))?;
            write_hashed(&mut out, &mut hasher, &self.buf)?;
            remaining -= want;
        }
        let crc = hasher.finalize();
        out.write_all(&crc.to_le_bytes())
            .map_err(|e| Error::io(format!("Failed to write index checksum: {e}")))?;
        out.flush()
            .map_err(|e| Error::io(format!("Failed to flush index file: {e}")))?;
        Ok(())
    }

    fn load(
        parts: &[Part],
        path: &Path,
        revision: &str,
        memory_limit: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        if revision.is_empty() || revision.len() > MAX_REVISION_BYTES {
            return Err(Error::argument("Index revision must be 1..65536 bytes"));
        }
        validate_memory_limit(memory_limit)?;
        check_cancelled(control)?;

        let mut src =
            File::open(path).map_err(|e| Error::io(format!("Failed to open index file: {e}")))?;
        let file_len = src
            .metadata()
            .map_err(|e| Error::io(format!("Failed to stat index file: {e}")))?
            .len();
        if file_len < (FIXED_HEADER_BYTES + 4) as u64 {
            return Err(Error::format("Truncated publication index file"));
        }

        let mut header = [0u8; FIXED_HEADER_BYTES];
        src.read_exact(&mut header)
            .map_err(|_| Error::format("Truncated publication index header"))?;
        if &header[0..8] != MAGIC {
            return Err(Error::format("Invalid publication index magic"));
        }
        let version = u32::from_le_bytes(header[8..12].try_into().unwrap());
        if version != FORMAT_VERSION {
            return Err(Error::format("Unsupported publication index version"));
        }
        let dir_hash = u64::from_le_bytes(header[12..20].try_into().unwrap());
        if dir_hash != directory_hash(parts) {
            return Err(Error::format(
                "Publication directory does not match saved index",
            ));
        }
        let rev_len = u32::from_le_bytes(header[20..24].try_into().unwrap()) as usize;
        let total_parts = u64::from_le_bytes(header[24..32].try_into().unwrap()) as usize;
        let indexed_parts = u64::from_le_bytes(header[32..40].try_into().unwrap()) as usize;
        let text_bytes = u64::from_le_bytes(header[40..48].try_into().unwrap()) as usize;
        if rev_len != revision.len() || total_parts != parts.len() || indexed_parts > total_parts {
            return Err(Error::format("Publication index metadata mismatch"));
        }
        let prefix_len = FIXED_HEADER_BYTES as u64 + rev_len as u64;
        let table_bytes = Self::data_start(total_parts);
        if file_len < prefix_len + table_bytes + 4 {
            return Err(Error::format("Truncated publication index payload"));
        }
        let body_bytes = (file_len - prefix_len - 4) as usize;

        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&header);
        let mut rev_buf = vec![0u8; rev_len];
        src.read_exact(&mut rev_buf)
            .map_err(|_| Error::format("Truncated publication index revision"))?;
        if rev_buf.as_slice() != revision.as_bytes() {
            return Err(Error::format("Publication index revision mismatch"));
        }
        hasher.update(&rev_buf);
        drop(rev_buf);

        let mut loaded = Self {
            file: create_backing_file()?,
            total_parts,
            indexed_parts,
            text_bytes,
            explicit_limit: memory_limit,
            disk_bytes: body_bytes,
            peak_memory_bytes: HANDLE_OVERHEAD,
            dir_hash,
            buf: Vec::new(),
        };
        loaded.ensure_buf();
        let cap = loaded.buf.capacity().max(MIN_IO_BUFFER);

        // Copy body (part table + payloads) to private temp file while computing CRC-32.
        let mut remaining = body_bytes;
        while remaining > 0 {
            check_cancelled(control)?;
            let want = remaining.min(cap);
            loaded.buf.resize(want, 0);
            src.read_exact(&mut loaded.buf)
                .map_err(|_| Error::format("Truncated publication index body"))?;
            hasher.update(&loaded.buf);
            loaded
                .file
                .write_all(&loaded.buf)
                .map_err(|e| Error::io(format!("Failed to spill loaded index: {e}")))?;
            remaining -= want;
        }
        let mut footer = [0u8; 4];
        src.read_exact(&mut footer)
            .map_err(|_| Error::format("Missing publication index checksum"))?;
        let stored_crc = u32::from_le_bytes(footer);
        if stored_crc != hasher.finalize() {
            return Err(Error::format("Publication index checksum mismatch"));
        }

        // Verify all part record bounds and total text size.
        let mut verified_text = 0u64;
        for part in 0..total_parts {
            check_cancelled(control)?;
            let rec = loaded.read_record(part)?;
            let is_indexed = (rec.flags & PART_FLAG_INDEXED) != 0;
            if part < indexed_parts && !is_indexed {
                return Err(Error::format("Corrupt indexed part flag"));
            }
            if part >= indexed_parts && is_indexed {
                return Err(Error::format("Corrupt unindexed part flag"));
            }
            let end = rec
                .data_offset
                .checked_add(rec.data_len)
                .ok_or_else(|| Error::format("Part record offset overflow"))?;
            if is_indexed && (rec.data_offset < table_bytes || end > body_bytes as u64) {
                return Err(Error::format("Part record out of file bounds"));
            }
            if is_indexed && (rec.flags & PART_FLAG_LINEAR) != 0 {
                verified_text = verified_text
                    .checked_add(rec.data_len)
                    .ok_or_else(|| Error::format("Text byte total overflow"))?;
            }
        }
        if verified_text != text_bytes as u64 {
            return Err(Error::format("Publication index text length mismatch"));
        }

        Ok(loaded)
    }
}

fn validate_memory_limit(memory_limit: usize) -> Result<()> {
    if memory_limit != 0 && memory_limit < MIN_MEMORY_LIMIT {
        return Err(Error::limit(
            "Index memory limit must be 0 or at least 512 bytes",
        ));
    }
    Ok(())
}

fn write_hashed(out: &mut File, hasher: &mut crc32fast::Hasher, data: &[u8]) -> Result<()> {
    hasher.update(data);
    out.write_all(data)
        .map_err(|e| Error::io(format!("Index save write failed: {e}")))
}

/// Bounded streaming UTF-8 character reader over a single part's spilled bytes,
/// reusing the index's single fixed-capacity `Vec<u8>`.
struct PartCharStream<'a> {
    file: &'a mut File,
    buf: &'a mut Vec<u8>,
    data_offset: u64,
    part_len: usize,
    file_pos: usize,
    buf_pos: usize,
    buf_len: usize,
    chunk_reads: u32,
}

impl<'a> PartCharStream<'a> {
    fn new(file: &'a mut File, buf: &'a mut Vec<u8>, data_offset: u64, part_len: usize) -> Self {
        Self {
            file,
            buf,
            data_offset,
            part_len,
            file_pos: 0,
            buf_pos: 0,
            buf_len: 0,
            chunk_reads: 0,
        }
    }

    fn seek_rounded(&mut self, raw_start: usize) -> Result<(usize, Option<char>)> {
        let clamped = raw_start.min(self.part_len);
        // Read up to 4 bytes before and 4 bytes after `clamped` to round forward
        // and recover the immediately preceding scalar for WHOLE_WORD checks.
        let back = clamped.saturating_sub(4);
        let ahead = (clamped + 4).min(self.part_len);
        let mut probe = [0u8; 8];
        let span = ahead - back;
        if span > 0 {
            self.file
                .seek(SeekFrom::Start(self.data_offset + back as u64))
                .map_err(|e| Error::io(format!("Index probe seek failed: {e}")))?;
            self.file
                .read_exact(&mut probe[..span])
                .map_err(|e| Error::io(format!("Index probe read failed: {e}")))?;
        }
        let rel = clamped - back;
        let rounded_rel = round_forward_utf8(&probe[..span], rel);
        let start_off = back + rounded_rel;

        // Decode the character immediately ending at `start_off` (if any).
        let prev_char = if start_off > 0 {
            let prev_end = rounded_rel;
            let mut prev_start = prev_end;
            while prev_start > 0 {
                prev_start -= 1;
                if (probe[prev_start] & 0xC0) != 0x80 {
                    break;
                }
            }
            std::str::from_utf8(&probe[prev_start..prev_end])
                .ok()
                .and_then(|s| s.chars().next_back())
        } else {
            None
        };

        self.file_pos = start_off;
        self.buf_pos = 0;
        self.buf_len = 0;
        self.file
            .seek(SeekFrom::Start(self.data_offset + start_off as u64))
            .map_err(|e| Error::io(format!("Index stream seek failed: {e}")))?;
        Ok((start_off, prev_char))
    }

    fn refill(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        self.chunk_reads = self.chunk_reads.wrapping_add(1);
        check_cancelled(control)?;
        let leftover = self.buf_len - self.buf_pos;
        if leftover > 0 && self.buf_pos > 0 {
            self.buf.copy_within(self.buf_pos..self.buf_len, 0);
        }
        self.buf_pos = 0;
        self.buf_len = leftover;
        let cap = self.buf.capacity().max(MIN_IO_BUFFER);
        let remaining = self.part_len.saturating_sub(self.file_pos);
        let space = cap.saturating_sub(leftover);
        let want = remaining.min(space);
        if want == 0 {
            return Ok(());
        }
        self.buf.resize(leftover + want, 0);
        self.file
            .read_exact(&mut self.buf[leftover..leftover + want])
            .map_err(|e| Error::io(format!("Index stream read failed: {e}")))?;
        self.file_pos += want;
        self.buf_len = leftover + want;
        Ok(())
    }

    fn next_char(&mut self, control: Option<&Control<'_>>) -> Result<Option<(usize, usize, char)>> {
        if self.buf_len - self.buf_pos < 4 && self.file_pos < self.part_len {
            self.refill(control)?;
        }
        if self.buf_pos >= self.buf_len {
            return Ok(None);
        }
        let byte_start = self.file_pos - (self.buf_len - self.buf_pos);
        let b0 = self.buf[self.buf_pos];
        let width = if b0 < 0x80 {
            1
        } else if (b0 & 0xE0) == 0xC0 {
            2
        } else if (b0 & 0xF0) == 0xE0 {
            3
        } else if (b0 & 0xF8) == 0xF0 {
            4
        } else {
            1
        };
        let avail = self.buf_len - self.buf_pos;
        let take = width.min(avail);
        let slice = &self.buf[self.buf_pos..self.buf_pos + take];
        self.buf_pos += take;
        let ch = std::str::from_utf8(slice)
            .ok()
            .and_then(|s| s.chars().next())
            .unwrap_or('\u{FFFD}');
        Ok(Some((byte_start, byte_start + take, ch)))
    }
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
        let mut slot = self
            .pub_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(PublicationIndex::new(self.parts(), memory_limit)?);
        } else if let Some(idx) = slot.as_mut() {
            idx.set_limit(memory_limit)?;
        }
        let idx = slot.as_mut().unwrap();
        idx.build_steps(self, max_parts, control)?;
        Ok(idx.stats())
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

    /// Search the publication index, auto-completing any unindexed parts on demand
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
        if needle.is_empty() || needle.len() > Limits::MAX_QUERY {
            return Err(Error::argument("Invalid search needle"));
        }
        if (flags & !(SEARCH_CASE_SENSITIVE | SEARCH_WHOLE_WORD | INDEX_IGNORE_DIACRITICS)) != 0 {
            return Err(Error::argument("Unknown index search flags"));
        }
        check_cancelled(control)?;

        let mut slot = self
            .pub_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(PublicationIndex::new(self.parts(), 0)?);
        }
        let idx = slot.as_mut().unwrap();
        if !idx.stats().complete {
            idx.build_steps(self, 0, control)?;
        }
        idx.search(needle, flags, cursor, max_results, control, visit)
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
        if slot.is_none() {
            *slot = Some(PublicationIndex::new(self.parts(), 0)?);
        }
        slot.as_mut()
            .unwrap()
            .save(path.as_ref(), revision, control)
    }

    /// Load and validate a persisted index from `path` (`exr_publication_index_load`).
    ///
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
