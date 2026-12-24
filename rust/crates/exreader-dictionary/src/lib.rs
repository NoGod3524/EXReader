// SPDX-License-Identifier: MIT

//! StarDict (2.4.2 / 3.0.0) and dictd dictionary lookup with true on-disk
//! random-access dictzip chunk decompression mirroring `include/exr/dictionary.h`
//! and `src/dictionary.c`.
//!
//! Indexes are loaded into memory; definition payloads remain on disk behind a
//! [`ByteSource`] and only the dictzip chunks touched by matched entries are read
//! and inflated. Ordinary non-RA gzip `.dict.dz` files are rejected.

use std::cmp::Ordering;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use crc32fast::Hasher as Crc32;
use exreader_core::error::{Error, Limits, Result, Status};
use exreader_core::source::{ByteSource, FileSource, read_exact_at, read_file_limited};
use flate2::{Decompress, FlushDecompress, Status as FlateStatus};
use unicode_casefold::UnicodeCaseFold;

const DICT_ENTRY_MAX: usize = 16 * 1024 * 1024;
const DICT_MAX_QUERY_BYTES: usize = 4096;
const DICT_MAX_RESULTS_PER_DICT: usize = 256;
const DICT_MAX_DICTIONARIES: usize = 64;
const DICT_MAX_IFO_BYTES: u64 = 1024 * 1024;
const DICT_MAX_HEADER_STR: usize = 65_536;
const DICT_MAX_SYN_BYTES: usize = 4096;

/// Dictionary metadata mirroring `exr_dictionary_info`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DictionaryInfo {
    /// Display book name from `.ifo` (`bookname`) or dictd stem.
    pub bookname: String,
    /// Format version (`"2.4.2"`, `"3.0.0"`, or `"dictd"`).
    pub version: String,
    /// StarDict `sametypesequence` (empty if per-entry typed; `"m"` for dictd).
    pub sametypesequence: String,
    /// Number of headword entries in the index.
    pub wordcount: u64,
    /// Number of synonym aliases (StarDict `.syn`).
    pub synwordcount: u64,
    /// Index byte length (uncompressed `.idx` or `.index`).
    pub idxfilesize: u64,
    /// Uncompressed dictionary payload size in bytes.
    pub data_size: u64,
    /// Offset field width in bits (`32` or `64`).
    pub idxoffsetbits: u32,
    /// Dictzip chunk size in bytes (`0` for uncompressed `.dict`).
    pub chunk_length: u32,
    /// Dictzip chunk count (`0` for uncompressed `.dict`).
    pub chunk_count: u32,
}

/// Match stage classification mirroring `exr_dictionary_match`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum DictionaryMatch {
    /// Exact headword match.
    Exact = 0,
    /// Prefix headword match.
    Prefix = 1,
    /// Exact synonym match.
    Synonym = 2,
    /// Unicode full case-folded exact, prefix, or synonym match.
    Folded = 3,
}

/// Single resolved dictionary lookup result mirroring `exr_dictionary_result`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionaryResult {
    /// Matched headword.
    pub word: String,
    /// Plain UTF-8 definition text with markup flattened and media skipped.
    pub definition: String,
    /// Extracted leading part-of-speech label, or empty string when absent.
    pub part_of_speech: String,
    /// Owning dictionary `bookname`.
    pub dictionary: String,
    /// Caller-supplied dictionary array index.
    pub dictionary_index: usize,
    /// Original index ordinal within the owning dictionary.
    pub entry_index: usize,
    /// Match stage that produced this entry.
    pub match_kind: DictionaryMatch,
}

/// Cumulative on-demand dictzip I/O counters mirroring `exr_dictionary_io`.
///
/// Excludes index and header reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DictionaryIo {
    /// Number of dictzip chunks successfully inflated.
    pub blocks_inflated: u64,
    /// Compressed chunk bytes read from the data source.
    pub compressed_bytes_read: u64,
    /// Plaintext bytes produced by chunk inflation.
    pub bytes_inflated: u64,
}

#[derive(Debug)]
struct DictEntry {
    word: String,
    offset: u64,
    size: u32,
}

#[derive(Debug)]
struct DictKey {
    key: String,
    entry: usize,
}

#[derive(Default)]
struct IoCounters {
    blocks_inflated: AtomicU64,
    compressed_bytes_read: AtomicU64,
    bytes_inflated: AtomicU64,
}

impl IoCounters {
    fn snapshot(&self) -> DictionaryIo {
        DictionaryIo {
            blocks_inflated: self.blocks_inflated.load(AtomicOrdering::Relaxed),
            compressed_bytes_read: self.compressed_bytes_read.load(AtomicOrdering::Relaxed),
            bytes_inflated: self.bytes_inflated.load(AtomicOrdering::Relaxed),
        }
    }
}

/// Read-only StarDict or dictd dictionary handle (`exr_dictionary`).
pub struct Dictionary {
    info: DictionaryInfo,
    source: Arc<dyn ByteSource>,
    entries: Vec<DictEntry>,
    keys: Vec<DictKey>,
    folded: Vec<DictKey>,
    synonyms: Vec<DictKey>,
    synfolded: Vec<DictKey>,
    /// Cumulative file offsets (`len == chunk_count + 1`) when dictzip-compressed.
    chunks: Option<Vec<u64>>,
    dictd: bool,
    io: IoCounters,
}

impl std::fmt::Debug for Dictionary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dictionary")
            .field("info", &self.info)
            .field("dictd", &self.dictd)
            .field("io", &self.io.snapshot())
            .finish_non_exhaustive()
    }
}

impl Dictionary {
    /// Open a StarDict `.ifo` or dictd `.index` dictionary from disk (`exr_dictionary_open`).
    ///
    /// Companion files share the same stem (`.idx`/`.idx.gz`, `.syn`, `.dict.dz`/`.dict`).
    /// Definition data remains on disk; `.dict.dz` must contain a valid dictzip `RA` table.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let p = path.as_ref();
        let path_str = p
            .to_str()
            .ok_or_else(|| Error::argument("Dictionary path must be valid UTF-8"))?;
        if path_str.len() > 32_700 {
            return Err(Error::argument("Dictionary path exceeds limit"));
        }
        let dot = path_str
            .rfind('.')
            .ok_or_else(|| Error::argument("Expected .ifo or .index"))?;
        let ext = &path_str[dot..];
        let stem = &path_str[..dot];
        let is_dictd = match ext {
            ".ifo" => false,
            ".index" => true,
            _ => return Err(Error::argument("Expected .ifo or .index")),
        };

        if is_dictd {
            let index_bytes = read_file_limited(p, Limits::MAX_INPUT)?;
            let bookname = stem.rsplit(['/', '\\']).next().unwrap_or(stem);
            let (entries, wordcount) = parse_dictd(&index_bytes)?;
            let (data_source, is_dz) = open_data_companion(stem)?;
            Self::open_dictd_parsed(
                bookname,
                index_bytes.len() as u64,
                entries,
                wordcount,
                data_source,
                is_dz,
            )
        } else {
            let ifo_bytes = read_file_limited(p, DICT_MAX_IFO_BYTES)?;
            let parsed_ifo = parse_ifo_bytes(&ifo_bytes)?;
            let idx_path = format!("{stem}.idx");
            let idx_bytes = load_idx_bytes(&idx_path, parsed_ifo.idxfilesize)?;
            let raw_entries =
                parse_idx_raw(&idx_bytes, parsed_ifo.wordcount, parsed_ifo.idxoffsetbits)?;
            let syn_path = format!("{stem}.syn");
            let syn_bytes = match read_file_limited(&syn_path, Limits::MAX_INPUT) {
                Ok(bytes) => Some(bytes),
                Err(err) if err.status == Status::Io && parsed_ifo.synwordcount == 0 => {
                    if Path::new(&syn_path).exists() {
                        return Err(err);
                    }
                    None
                }
                Err(err) => return Err(err),
            };
            let raw_synonyms = if parsed_ifo.synwordcount > 0 || syn_bytes.is_some() {
                let syn_data = syn_bytes
                    .as_deref()
                    .ok_or_else(|| Error::io("Missing StarDict .syn file"))?;
                parse_syn_raw(syn_data, parsed_ifo.synwordcount, parsed_ifo.wordcount)?
            } else {
                Vec::new()
            };
            let (data_source, is_dz) = open_data_companion(stem)?;
            Self::open_stardict_parsed(parsed_ifo, raw_entries, raw_synonyms, data_source, is_dz)
        }
    }

    /// Open a StarDict dictionary from in-memory metadata/index buffers and a
    /// seekable data [`ByteSource`] (supports short-read testing and custom I/O).
    pub fn open_stardict_sources(
        ifo: &[u8],
        idx: &[u8],
        syn: Option<&[u8]>,
        data: Arc<dyn ByteSource>,
        data_is_dz: bool,
    ) -> Result<Self> {
        if ifo.len() as u64 > DICT_MAX_IFO_BYTES {
            return Err(Error::format("StarDict .ifo exceeds 1 MiB"));
        }
        let parsed_ifo = parse_ifo_bytes(ifo)?;
        Self::open_stardict_sources_parsed(parsed_ifo, idx, syn, data, data_is_dz)
    }

    /// Open a dictd dictionary from an in-memory `.index` buffer and a seekable
    /// data [`ByteSource`].
    pub fn open_dictd_source(
        bookname: &str,
        index: &[u8],
        data: Arc<dyn ByteSource>,
        data_is_dz: bool,
    ) -> Result<Self> {
        if index.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("dictd index exceeds 128 MiB"));
        }
        let (entries, wordcount) = parse_dictd(index)?;
        Self::open_dictd_parsed(
            bookname,
            index.len() as u64,
            entries,
            wordcount,
            data,
            data_is_dz,
        )
    }

    fn open_dictd_parsed(
        bookname: &str,
        idxfilesize: u64,
        entries: Vec<DictEntry>,
        wordcount: u64,
        data: Arc<dyn ByteSource>,
        data_is_dz: bool,
    ) -> Result<Self> {
        let mut info = DictionaryInfo {
            bookname: bookname.to_owned(),
            version: "dictd".to_owned(),
            sametypesequence: "m".to_owned(),
            wordcount,
            synwordcount: 0,
            idxfilesize,
            data_size: 0,
            idxoffsetbits: 64,
            chunk_length: 0,
            chunk_count: 0,
        };
        let chunks = init_data_source(&data, data_is_dz, &mut info)?;
        let (keys, folded) = build_headword_keys(&entries, info.data_size)?;
        Ok(Self {
            info,
            source: data,
            entries,
            keys,
            folded,
            synonyms: Vec::new(),
            synfolded: Vec::new(),
            chunks,
            dictd: true,
            io: IoCounters::default(),
        })
    }

    fn open_stardict_sources_parsed(
        info: DictionaryInfo,
        idx: &[u8],
        syn: Option<&[u8]>,
        data: Arc<dyn ByteSource>,
        data_is_dz: bool,
    ) -> Result<Self> {
        if idx.len() as u64 != info.idxfilesize {
            return Err(Error::format("idxfilesize mismatch"));
        }
        let raw_entries = parse_idx_raw(idx, info.wordcount, info.idxoffsetbits)?;
        let raw_synonyms = if info.synwordcount > 0 || syn.is_some() {
            let syn_data = syn.ok_or_else(|| Error::io("Missing StarDict .syn file"))?;
            parse_syn_raw(syn_data, info.synwordcount, info.wordcount)?
        } else {
            Vec::new()
        };
        Self::open_stardict_parsed(info, raw_entries, raw_synonyms, data, data_is_dz)
    }

    fn open_stardict_parsed(
        mut info: DictionaryInfo,
        raw_entries: Vec<(&[u8], u64, u32)>,
        raw_synonyms: Vec<(&[u8], usize)>,
        data: Arc<dyn ByteSource>,
        data_is_dz: bool,
    ) -> Result<Self> {
        let chunks = init_data_source(&data, data_is_dz, &mut info)?;

        let mut entries = Vec::with_capacity(raw_entries.len());
        for (word_bytes, offset, size) in raw_entries {
            if offset > info.data_size || u64::from(size) > info.data_size - offset {
                return Err(Error::format("Entry outside dictionary data"));
            }
            if size as usize > DICT_ENTRY_MAX {
                return Err(Error::limit("Dictionary entry too large"));
            }
            let word = std::str::from_utf8(word_bytes)
                .map_err(|_| Error::encoding("Invalid UTF-8 dictionary word"))?
                .to_owned();
            entries.push(DictEntry { word, offset, size });
        }

        let (keys, folded) = build_validated_headword_keys(&entries)?;
        let mut synonyms = Vec::with_capacity(raw_synonyms.len());
        let mut synfolded = Vec::with_capacity(raw_synonyms.len());
        for (key_bytes, entry) in raw_synonyms {
            let key = std::str::from_utf8(key_bytes)
                .map_err(|_| Error::encoding("Invalid UTF-8 dictionary synonym"))?
                .to_owned();
            let folded_key = fold_word(&key)?;
            synonyms.push(DictKey { key, entry });
            synfolded.push(DictKey {
                key: folded_key,
                entry,
            });
        }
        synonyms.sort_by(compare_key);
        synfolded.sort_by(compare_key);

        Ok(Self {
            info,
            source: data,
            entries,
            keys,
            folded,
            synonyms,
            synfolded,
            chunks,
            dictd: false,
            io: IoCounters::default(),
        })
    }

    /// Borrowed dictionary metadata (`exr_dictionary_get_info`).
    pub fn info(&self) -> &DictionaryInfo {
        &self.info
    }

    /// Cumulative on-demand dictzip I/O counters (`exr_dictionary_get_io`).
    pub fn io(&self) -> DictionaryIo {
        self.io.snapshot()
    }

    /// Query one or more dictionaries in caller order (`exr_dictionary_query`).
    ///
    /// Per dictionary, runs stages in order: exact, prefix, synonym, then Unicode
    /// full case-folded (exact, prefix, synonym), stopping at the first non-empty
    /// stage. `dictionaries.len() <= 64`, `limit` in `1..=256`.
    pub fn query(
        dictionaries: &[&Dictionary],
        query: &str,
        limit: usize,
    ) -> Result<Vec<DictionaryResult>> {
        if dictionaries.len() > DICT_MAX_DICTIONARIES
            || limit == 0
            || limit > DICT_MAX_RESULTS_PER_DICT
        {
            return Err(Error::argument("Invalid dictionary query arguments"));
        }
        if query.len() > DICT_MAX_QUERY_BYTES {
            return Err(Error::limit("Dictionary query exceeds 4 KiB"));
        }
        if query.is_empty() || dictionaries.is_empty() {
            return Ok(Vec::new());
        }
        let folded_query = fold_word(query)?;
        let mut results = Vec::new();
        for (dict_idx, dict) in dictionaries.iter().enumerate() {
            let begin = results.len();
            for stage in 0u32..6 {
                if results.len() != begin {
                    break;
                }
                let is_syn = stage == 2 || stage == 5;
                let is_prefix = stage == 1 || stage == 4;
                let keys = if is_syn {
                    if stage == 2 {
                        &dict.synonyms
                    } else {
                        &dict.synfolded
                    }
                } else if stage < 3 {
                    &dict.keys
                } else {
                    &dict.folded
                };
                let q = if stage < 3 { query } else { &folded_query };
                let start = lower_bound_key(keys, q);
                for item in &keys[start..] {
                    if results.len() - begin >= limit {
                        break;
                    }
                    let matched = if is_prefix {
                        item.key.starts_with(q)
                    } else {
                        item.key == q
                    };
                    if !matched {
                        break;
                    }
                    if results[begin..]
                        .iter()
                        .any(|r: &DictionaryResult| r.entry_index == item.entry)
                    {
                        continue;
                    }
                    let entry = &dict.entries[item.entry];
                    let (definition, part_of_speech) = dict.decode_definition(entry)?;
                    let match_kind = match stage {
                        0 => DictionaryMatch::Exact,
                        1 => DictionaryMatch::Prefix,
                        2 => DictionaryMatch::Synonym,
                        _ => DictionaryMatch::Folded,
                    };
                    results.push(DictionaryResult {
                        word: entry.word.clone(),
                        definition,
                        part_of_speech,
                        dictionary: dict.info.bookname.clone(),
                        dictionary_index: dict_idx,
                        entry_index: item.entry,
                        match_kind,
                    });
                }
            }
        }
        Ok(results)
    }

    fn read_entry(&self, entry: &DictEntry) -> Result<Vec<u8>> {
        let size = entry.size as usize;
        if size == 0 {
            return Ok(Vec::new());
        }
        let Some(chunks) = &self.chunks else {
            let mut out = vec![0u8; size];
            read_exact_at(self.source.as_ref(), entry.offset, &mut out, None)?;
            return Ok(out);
        };
        let chunk_len = u64::from(self.info.chunk_length);
        let first = (entry.offset / chunk_len) as usize;
        let last = ((entry.offset + u64::from(entry.size) - 1) / chunk_len) as usize;
        let mut out = vec![0u8; size];
        let mut written = 0usize;
        let mut plain = vec![0u8; chunk_len as usize + 1];
        let mut compressed = Vec::new();
        for (i, pair) in chunks[first..=last + 1].windows(2).enumerate() {
            let chunk_idx = first + i;
            let start_off = pair[0];
            let amount = (pair[1] - pair[0]) as usize;
            compressed.resize(amount + 5, 0);
            read_exact_at(
                self.source.as_ref(),
                start_off,
                &mut compressed[..amount],
                None,
            )?;
            self.io
                .compressed_bytes_read
                .fetch_add(amount as u64, AtomicOrdering::Relaxed);
            // Each dictzip chunk ends at Z_FULL_FLUSH; append an empty final stored
            // block so raw inflate validates the complete chunk boundary.
            compressed[amount..amount + 5].copy_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
            let mut dec = Decompress::new(false);
            let status = dec
                .decompress(&compressed, &mut plain, FlushDecompress::Finish)
                .map_err(|_| Error::format("Invalid dictzip chunk"))?;
            let remaining = self.info.data_size - (chunk_idx as u64) * chunk_len;
            let expected = remaining.min(chunk_len) as usize;
            if status != FlateStatus::StreamEnd
                || dec.total_out() as usize != expected
                || (dec.total_in() as usize) < amount
            {
                return Err(Error::format("Invalid dictzip chunk"));
            }
            self.io
                .blocks_inflated
                .fetch_add(1, AtomicOrdering::Relaxed);
            self.io
                .bytes_inflated
                .fetch_add(expected as u64, AtomicOrdering::Relaxed);
            let skip = if chunk_idx == first {
                (entry.offset % chunk_len) as usize
            } else {
                0
            };
            let take = (size - written).min(expected - skip);
            out[written..written + take].copy_from_slice(&plain[skip..skip + take]);
            written += take;
        }
        Ok(out)
    }

    fn decode_definition(&self, entry: &DictEntry) -> Result<(String, String)> {
        let bytes = self.read_entry(entry)?;
        let n = bytes.len();
        let types = self.info.sametypesequence.as_bytes();
        let mut at = 0usize;
        let mut seq = 0usize;
        let mut text = Vec::new();
        while at < n {
            let ty = if self.dictd {
                b'm'
            } else if !types.is_empty() {
                if seq >= types.len() {
                    return Err(Error::format("Invalid StarDict definition sequence"));
                }
                let t = types[seq];
                seq += 1;
                t
            } else {
                let t = bytes[at];
                at += 1;
                t
            };
            let is_binary = ty.is_ascii_uppercase();
            let is_last = self.dictd || (!types.is_empty() && seq == types.len());
            if !is_binary && !ty.is_ascii_lowercase() {
                return Err(Error::format("Invalid StarDict definition field type"));
            }
            let len = if is_last {
                n - at
            } else if is_binary {
                if n - at < 4 {
                    return Err(Error::format("Truncated StarDict binary field"));
                }
                let len =
                    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
                        as usize;
                at += 4;
                len
            } else {
                let Some(zero) = bytes[at..].iter().position(|&b| b == 0) else {
                    return Err(Error::format("Unterminated StarDict text field"));
                };
                zero
            };
            if len > n - at {
                return Err(Error::format("StarDict field extends past entry"));
            }
            if !is_binary {
                let markup = matches!(ty, b'h' | b'g' | b'x' | b'y');
                line_break(&mut text);
                append_text_field(&mut text, &bytes[at..at + len], markup)?;
            }
            at += len;
            if !is_last && !is_binary {
                at += 1;
            }
            if is_last {
                break;
            }
        }
        if !(types.is_empty() || self.dictd || seq == types.len() || n == 0 && types.len() == 1) {
            return Err(Error::format("StarDict sametypesequence mismatch"));
        }
        while text.last() == Some(&b'\n') {
            text.pop();
        }
        let plain = String::from_utf8(text)
            .map_err(|_| Error::encoding("Invalid UTF-8 dictionary definition"))?;
        let pos = extract_pos(&plain).to_owned();
        Ok((plain, pos))
    }
}

fn open_data_companion(stem: &str) -> Result<(Arc<dyn ByteSource>, bool)> {
    let dz_path = format!("{stem}.dict.dz");
    match FileSource::open_with_limit(&dz_path, i64::MAX as u64) {
        Ok(src) => Ok((Arc::new(src), true)),
        Err(err) if err.status == Status::Io && !Path::new(&dz_path).exists() => {
            let plain_path = format!("{stem}.dict");
            let src = FileSource::open_with_limit(&plain_path, i64::MAX as u64)?;
            Ok((Arc::new(src), false))
        }
        Err(err) => Err(err),
    }
}

fn init_data_source(
    data: &Arc<dyn ByteSource>,
    is_dz: bool,
    info: &mut DictionaryInfo,
) -> Result<Option<Vec<u64>>> {
    if !is_dz {
        info.data_size = data.size();
        return Ok(None);
    }
    let (_start, chunks) = parse_gzip_header(data.as_ref(), Some(info))?;
    Ok(chunks)
}

fn parse_gzip_header(
    source: &dyn ByteSource,
    mut dict_info: Option<&mut DictionaryInfo>,
) -> Result<(u64, Option<Vec<u64>>)> {
    let mut h = [0u8; 10];
    read_exact_at(source, 0, &mut h, None).map_err(|err| {
        if source.size() < 10 {
            Error::format("Dictionary range outside file")
        } else {
            err
        }
    })?;
    if h[0] != 31 || h[1] != 139 || h[2] != 8 || (h[3] & 0xe0) != 0 {
        return Err(Error::format("Invalid gzip header"));
    }
    let flags = h[3];
    let mut at = 10u64;
    let mut raw_chunks: Option<Vec<u64>> = None;
    let mut chunk_length = 0u32;
    let mut chunk_count = 0u32;

    if (flags & 4) != 0 {
        let mut xlen_buf = [0u8; 2];
        read_at_format(source, 10, &mut xlen_buf)?;
        let xlen = u16::from_le_bytes(xlen_buf) as usize;
        at = 12 + xlen as u64;
        let mut extra = vec![0u8; xlen];
        if xlen > 0 {
            read_at_format(source, 12, &mut extra)?;
        }
        let mut i = 0usize;
        while i < xlen {
            if xlen - i < 4 {
                return Err(Error::format("Invalid dictzip extra table"));
            }
            let si1 = extra[i];
            let si2 = extra[i + 1];
            let len = usize::from(u16::from_le_bytes([extra[i + 2], extra[i + 3]]));
            if len > xlen - i - 4 {
                return Err(Error::format("Invalid dictzip extra table"));
            }
            if dict_info.is_some() && si1 == b'R' && si2 == b'A' {
                let ra = &extra[i + 4..i + 4 + len];
                if raw_chunks.is_some() || len < 6 {
                    return Err(Error::format("Invalid dictzip extra table"));
                }
                let ver = u16::from_le_bytes([ra[0], ra[1]]);
                let chlen = u16::from_le_bytes([ra[2], ra[3]]);
                let chcnt = u16::from_le_bytes([ra[4], ra[5]]);
                if ver != 1 || chlen == 0 || chcnt == 0 || len != 6 + 2 * usize::from(chcnt) {
                    return Err(Error::format("Invalid dictzip extra table"));
                }
                let mut table = Vec::with_capacity(usize::from(chcnt) + 1);
                table.push(0u64);
                let mut sum = 0u64;
                for j in 0..usize::from(chcnt) {
                    let sz = u16::from_le_bytes([ra[6 + 2 * j], ra[7 + 2 * j]]);
                    if sz == 0 {
                        return Err(Error::format("Invalid dictzip extra table"));
                    }
                    sum += u64::from(sz);
                    table.push(sum);
                }
                chunk_length = u32::from(chlen);
                chunk_count = u32::from(chcnt);
                raw_chunks = Some(table);
            }
            i += 4 + len;
        }
    }

    for flag in [8u8, 16u8] {
        if (flags & flag) != 0 {
            let mut n = 0usize;
            loop {
                n += 1;
                if n > DICT_MAX_HEADER_STR {
                    return Err(Error::limit("Gzip header string too long"));
                }
                let mut ch = [0u8; 1];
                read_at_format(source, at, &mut ch)?;
                at += 1;
                if ch[0] == 0 {
                    break;
                }
            }
        }
    }

    if (flags & 2) != 0 {
        let header_len =
            usize::try_from(at).map_err(|_| Error::format("Invalid gzip header checksum"))?;
        let mut header = vec![0u8; header_len + 2];
        read_at_format(source, 0, &mut header)?;
        let mut crc = Crc32::new();
        crc.update(&header[..header_len]);
        let want = u16::from_le_bytes([header[header_len], header[header_len + 1]]);
        if (crc.finalize() & 0xffff) as u16 != want {
            return Err(Error::format("Invalid gzip header checksum"));
        }
        at += 2;
    }

    let total = source.size();
    if total < 8 || at > total - 8 {
        return Err(Error::format("Truncated gzip"));
    }
    let mut trailer = [0u8; 8];
    read_at_format(source, total - 8, &mut trailer)?;

    if let Some(info) = dict_info.take() {
        let Some(mut table) = raw_chunks else {
            return Err(Error::unsupported(".dict.dz requires a dictzip RA table"));
        };
        let n = u64::from(chunk_count);
        let len = u64::from(chunk_length);
        let data_size = u64::from(u32::from_le_bytes([
            trailer[4], trailer[5], trailer[6], trailer[7],
        ]));
        if table[table.len() - 1] > total - at - 8
            || data_size > n * len
            || data_size <= (n - 1) * len
        {
            return Err(Error::format(
                "Dictzip chunk table disagrees with file size",
            ));
        }
        for offset in &mut table {
            *offset += at;
        }
        info.chunk_length = chunk_length;
        info.chunk_count = chunk_count;
        info.data_size = data_size;
        return Ok((at, Some(table)));
    }

    Ok((at, None))
}

fn read_at_format(source: &dyn ByteSource, offset: u64, buf: &mut [u8]) -> Result<()> {
    let end = offset
        .checked_add(buf.len() as u64)
        .ok_or_else(|| Error::format("Dictionary range outside file"))?;
    if end > source.size() {
        return Err(Error::format("Dictionary range outside file"));
    }
    read_exact_at(source, offset, buf, None)
}

fn load_idx_bytes(path: &str, expected: u64) -> Result<Vec<u8>> {
    match read_file_limited(path, Limits::MAX_INPUT) {
        Ok(bytes) => {
            if bytes.len() as u64 != expected {
                return Err(Error::format("idxfilesize mismatch"));
            }
            return Ok(bytes);
        }
        Err(err) if err.status == Status::Io && !Path::new(path).exists() => {}
        Err(err) => return Err(err),
    }
    let gz_path = format!("{path}.gz");
    let source = FileSource::open_with_limit(&gz_path, Limits::MAX_INPUT)?;
    let (start, _) = parse_gzip_header(&source, None)?;
    let amount = (source.size() - start) as usize;
    if amount < 8 {
        return Err(Error::format("Invalid compressed index"));
    }
    let mut compressed = vec![0u8; amount];
    read_at_format(&source, start, &mut compressed)?;
    let expected_usize =
        usize::try_from(expected).map_err(|_| Error::limit("StarDict index limit exceeded"))?;
    let mut plain = vec![0u8; expected_usize];
    let mut dec = Decompress::new(false);
    let rc = dec
        .decompress(
            &compressed[..amount - 8],
            &mut plain,
            FlushDecompress::Finish,
        )
        .map_err(|_| Error::format("Invalid compressed index"))?;
    let want_crc = u32::from_le_bytes([
        compressed[amount - 8],
        compressed[amount - 7],
        compressed[amount - 6],
        compressed[amount - 5],
    ]);
    let want_size = u32::from_le_bytes([
        compressed[amount - 4],
        compressed[amount - 3],
        compressed[amount - 2],
        compressed[amount - 1],
    ]);
    let mut crc = Crc32::new();
    crc.update(&plain);
    if rc != FlateStatus::StreamEnd
        || dec.total_out() != expected
        || u64::from(want_size) != expected
        || crc.finalize() != want_crc
    {
        return Err(Error::format("Invalid compressed index"));
    }
    Ok(plain)
}

fn parse_ifo_bytes(bytes: &[u8]) -> Result<DictionaryInfo> {
    if bytes.contains(&0) {
        return Err(Error::format("Invalid StarDict .ifo NUL byte"));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::encoding("Invalid UTF-8 in StarDict .ifo"))?;
    let mut lines = text.split('\n');
    let Some(first) = lines.next() else {
        return Err(Error::format("Missing StarDict magic"));
    };
    if lines.clone().next().is_none() && !text.ends_with('\n') {
        return Err(Error::format("Invalid StarDict .ifo header"));
    }
    if first.strip_suffix('\r').unwrap_or(first) != "StarDict's dict ifo file" {
        return Err(Error::format("Invalid StarDict magic"));
    }

    let mut info = DictionaryInfo {
        idxoffsetbits: 32,
        ..DictionaryInfo::default()
    };
    let mut seen = 0u32;
    for raw in lines {
        if raw.is_empty() {
            continue;
        }
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let bit = match key {
            "bookname" => {
                if value.is_empty() {
                    return Err(Error::format("Empty StarDict bookname"));
                }
                value.clone_into(&mut info.bookname);
                1
            }
            "version" => {
                value.clone_into(&mut info.version);
                2
            }
            "wordcount" => {
                info.wordcount = parse_decimal(value)?;
                4
            }
            "idxfilesize" => {
                info.idxfilesize = parse_decimal(value)?;
                8
            }
            "synwordcount" => {
                info.synwordcount = parse_decimal(value)?;
                16
            }
            "idxoffsetbits" => {
                let bits = parse_decimal(value)?;
                if bits != 32 && bits != 64 {
                    return Err(Error::format("Invalid StarDict idxoffsetbits"));
                }
                info.idxoffsetbits = bits as u32;
                32
            }
            "sametypesequence" => {
                if value.len() > 32 {
                    return Err(Error::limit("sametypesequence exceeds 32 bytes"));
                }
                if !value.bytes().all(|b| b.is_ascii_alphabetic()) {
                    return Err(Error::format("Invalid StarDict sametypesequence"));
                }
                value.clone_into(&mut info.sametypesequence);
                64
            }
            _ => 0,
        };
        if bit != 0 {
            if (seen & bit) != 0 {
                return Err(Error::format("Duplicate StarDict metadata"));
            }
            seen |= bit;
        }
    }
    if (seen & 15) != 15
        || (info.version != "2.4.2" && info.version != "3.0.0")
        || (info.idxoffsetbits == 64 && info.version != "3.0.0")
    {
        return Err(Error::format("Missing or unsupported StarDict metadata"));
    }
    if info.wordcount == 0
        || info.wordcount as usize > Limits::MAX_ITEMS
        || info.synwordcount as usize > Limits::MAX_ITEMS
        || info.idxfilesize > Limits::MAX_INPUT
    {
        return Err(Error::limit("StarDict index limit exceeded"));
    }
    Ok(info)
}

fn parse_idx_raw(idx: &[u8], wordcount: u64, idxoffsetbits: u32) -> Result<Vec<(&[u8], u64, u32)>> {
    let width = (idxoffsetbits / 8) as usize;
    let count =
        usize::try_from(wordcount).map_err(|_| Error::limit("StarDict index limit exceeded"))?;
    let mut entries = Vec::with_capacity(count.min(4096));
    let mut at = 0usize;
    for _ in 0..count {
        let Some(rel_zero) = idx[at..].iter().position(|&b| b == 0) else {
            return Err(Error::format("Invalid idx word"));
        };
        if rel_zero == 0 || rel_zero >= 256 {
            return Err(Error::format("Invalid idx word"));
        }
        let word = &idx[at..at + rel_zero];
        at += rel_zero + 1;
        if idx.len() - at < width + 4 {
            return Err(Error::format("Truncated idx record"));
        }
        let offset = if width == 8 {
            u64::from_be_bytes([
                idx[at],
                idx[at + 1],
                idx[at + 2],
                idx[at + 3],
                idx[at + 4],
                idx[at + 5],
                idx[at + 6],
                idx[at + 7],
            ])
        } else {
            u64::from(u32::from_be_bytes([
                idx[at],
                idx[at + 1],
                idx[at + 2],
                idx[at + 3],
            ]))
        };
        let size = u32::from_be_bytes([
            idx[at + width],
            idx[at + width + 1],
            idx[at + width + 2],
            idx[at + width + 3],
        ]);
        at += width + 4;
        entries.push((word, offset, size));
    }
    if at != idx.len() {
        return Err(Error::format("wordcount disagrees with idx"));
    }
    Ok(entries)
}

fn parse_syn_raw(syn: &[u8], synwordcount: u64, wordcount: u64) -> Result<Vec<(&[u8], usize)>> {
    if synwordcount > (syn.len() / 6) as u64 {
        return Err(Error::format("Invalid StarDict .syn file"));
    }
    let count = usize::try_from(synwordcount)
        .map_err(|_| Error::limit("StarDict synonym limit exceeded"))?;
    let mut out = Vec::with_capacity(count.min(4096));
    let mut at = 0usize;
    for _ in 0..count {
        let Some(rel_zero) = syn[at..].iter().position(|&b| b == 0) else {
            return Err(Error::format("Invalid StarDict synonym"));
        };
        // Modern Wiktionary exports also use long fragment/link aliases.
        if rel_zero == 0 || rel_zero > DICT_MAX_SYN_BYTES {
            return Err(Error::format("Invalid StarDict synonym"));
        }
        let key = &syn[at..at + rel_zero];
        at += rel_zero + 1;
        if syn.len() - at < 4 {
            return Err(Error::format("Truncated StarDict synonym"));
        }
        let entry = u64::from(u32::from_be_bytes([
            syn[at],
            syn[at + 1],
            syn[at + 2],
            syn[at + 3],
        ]));
        at += 4;
        if entry >= wordcount {
            return Err(Error::format("Synonym references out-of-range entry"));
        }
        out.push((key, entry as usize));
    }
    if at != syn.len() {
        return Err(Error::format("synwordcount disagrees with .syn"));
    }
    Ok(out)
}

fn parse_dictd(index: &[u8]) -> Result<(Vec<DictEntry>, u64)> {
    let mut entries = Vec::new();
    let mut at = 0usize;
    while at < index.len() && index[at] != 0 {
        let rel_end = index[at..].iter().position(|&b| b == b'\n');
        let line_end = rel_end.map_or(index.len(), |r| at + r);
        let mut line = &index[at..line_end];
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        let Some(tab1) = line.iter().position(|&b| b == b'\t') else {
            return Err(Error::format("Invalid dictd index"));
        };
        let rest = &line[tab1 + 1..];
        let Some(tab2_rel) = rest.iter().position(|&b| b == b'\t') else {
            return Err(Error::format("Invalid dictd index"));
        };
        let word_bytes = &line[..tab1];
        if word_bytes.is_empty() || word_bytes.len() >= 256 || word_bytes.contains(&0) {
            return Err(Error::format("Invalid dictd index"));
        }
        let offset = parse_dictd_base64(&rest[..tab2_rel])?;
        let length = parse_dictd_base64(&rest[tab2_rel + 1..])?;
        if length > DICT_ENTRY_MAX as u64 {
            return Err(Error::format("Invalid dictd entry length"));
        }
        if entries.len() >= Limits::MAX_ITEMS {
            return Err(Error::limit("dictd index limit exceeded"));
        }
        let word = std::str::from_utf8(word_bytes)
            .map_err(|_| Error::encoding("Invalid UTF-8 dictionary word"))?
            .to_owned();
        entries.push(DictEntry {
            word,
            offset,
            size: length as u32,
        });
        match rel_end {
            Some(_) => at = line_end + 1,
            None => break,
        }
    }
    if entries.is_empty() {
        return Err(Error::format("Empty dictd index"));
    }
    let count = entries.len() as u64;
    Ok((entries, count))
}

fn build_headword_keys(
    entries: &[DictEntry],
    data_size: u64,
) -> Result<(Vec<DictKey>, Vec<DictKey>)> {
    for entry in entries {
        if entry.offset > data_size || u64::from(entry.size) > data_size - entry.offset {
            return Err(Error::format("Entry outside dictionary data"));
        }
        if entry.size as usize > DICT_ENTRY_MAX {
            return Err(Error::limit("Dictionary entry too large"));
        }
    }
    build_validated_headword_keys(entries)
}

fn build_validated_headword_keys(entries: &[DictEntry]) -> Result<(Vec<DictKey>, Vec<DictKey>)> {
    let mut keys = Vec::with_capacity(entries.len());
    let mut folded = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        let f = fold_word(&entry.word)?;
        keys.push(DictKey {
            key: entry.word.clone(),
            entry: idx,
        });
        folded.push(DictKey { key: f, entry: idx });
    }
    keys.sort_by(compare_key);
    folded.sort_by(compare_key);
    Ok((keys, folded))
}

fn fold_word(word: &str) -> Result<String> {
    if word.contains('\0') {
        return Err(Error::encoding("Invalid NUL in dictionary word"));
    }
    Ok(word.case_fold().collect())
}

fn compare_key(a: &DictKey, b: &DictKey) -> Ordering {
    a.key
        .as_bytes()
        .cmp(b.key.as_bytes())
        .then_with(|| a.entry.cmp(&b.entry))
}

fn lower_bound_key(keys: &[DictKey], query: &str) -> usize {
    let qb = query.as_bytes();
    keys.partition_point(|k| k.key.as_bytes() < qb)
}

fn parse_decimal(s: &str) -> Result<u64> {
    if s.is_empty() {
        return Err(Error::format("Invalid StarDict number"));
    }
    let mut val = 0u64;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return Err(Error::format("Invalid StarDict number"));
        }
        val = val
            .checked_mul(10)
            .and_then(|v| v.checked_add(u64::from(b - b'0')))
            .ok_or_else(|| Error::format("Invalid StarDict number"))?;
    }
    Ok(val)
}

fn parse_dictd_base64(bytes: &[u8]) -> Result<u64> {
    if bytes.is_empty() {
        return Err(Error::format("Invalid dictd base64 number"));
    }
    let mut val = 0u64;
    for &b in bytes {
        let digit = match b {
            b'A'..=b'Z' => u64::from(b - b'A'),
            b'a'..=b'z' => u64::from(b - b'a') + 26,
            b'0'..=b'9' => u64::from(b - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(Error::format("Invalid dictd base64 number")),
        };
        val = val
            .checked_mul(64)
            .and_then(|v| v.checked_add(digit))
            .ok_or_else(|| Error::format("Invalid dictd base64 number"))?;
    }
    Ok(val)
}

fn line_break(out: &mut Vec<u8>) {
    if !out.is_empty() && out.last() != Some(&b'\n') {
        out.push(b'\n');
    }
}

fn append_text_field(out: &mut Vec<u8>, bytes: &[u8], markup: bool) -> Result<()> {
    let mut i = 0usize;
    while i < bytes.len() {
        if markup
            && bytes[i] == b'<'
            && let Some(end_rel) = bytes[i..].iter().position(|&b| b == b'>')
        {
            let mut j = i + 1;
            let closing = j < bytes.len() && bytes[j] == b'/';
            if closing {
                j += 1;
            }
            let start = j;
            while j < bytes.len() && bytes[j].is_ascii_alphabetic() && j - start < 31 {
                j += 1;
            }
            let tag = &bytes[start..j];
            if tag.eq_ignore_ascii_case(b"br")
                || tag.eq_ignore_ascii_case(b"p")
                || tag.eq_ignore_ascii_case(b"div")
                || tag.eq_ignore_ascii_case(b"li")
                || tag.eq_ignore_ascii_case(b"def")
                || tag.eq_ignore_ascii_case(b"tr")
            {
                line_break(out);
            }
            if tag.eq_ignore_ascii_case(b"li") && !closing {
                out.extend_from_slice("• ".as_bytes());
            }
            i += end_rel + 1;
            continue;
        }
        if markup
            && bytes[i] == b'&'
            && let Some(end_rel) = bytes[i..bytes.len().min(i + 16)]
                .iter()
                .position(|&b| b == b';')
        {
            let entity = &bytes[i..=(i + end_rel)];
            let cp = match entity {
                b"&lt;" => Some('<'),
                b"&gt;" => Some('>'),
                b"&amp;" => Some('&'),
                b"&quot;" => Some('"'),
                b"&apos;" => Some('\''),
                b"&nbsp;" => Some(' '),
                _ if entity.starts_with(b"&#") && entity.len() > 3 => {
                    let body = &entity[2..entity.len() - 1];
                    let (radix, digits) = if body.starts_with(b"x") || body.starts_with(b"X") {
                        (16u32, &body[1..])
                    } else {
                        (10u32, body)
                    };
                    if digits.is_empty() {
                        None
                    } else {
                        let mut v = 0u32;
                        let mut ok = true;
                        for &d in digits {
                            let digit = match d {
                                b'0'..=b'9' => u32::from(d - b'0'),
                                b'a'..=b'f' if radix == 16 => u32::from(d - b'a') + 10,
                                b'A'..=b'F' if radix == 16 => u32::from(d - b'A') + 10,
                                _ => {
                                    ok = false;
                                    break;
                                }
                            };
                            if digit >= radix {
                                ok = false;
                                break;
                            }
                            v = match v.checked_mul(radix).and_then(|x| x.checked_add(digit)) {
                                Some(next) if next <= 0x10_ffff => next,
                                _ => {
                                    ok = false;
                                    break;
                                }
                            };
                        }
                        if ok && v != 0 {
                            char::from_u32(v)
                        } else {
                            None
                        }
                    }
                }
                _ => None,
            };
            if let Some(ch) = cp {
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                i += end_rel + 1;
                continue;
            }
        }
        if bytes[i] == b'\r' {
            out.push(b'\n');
            i += 1;
            if i < bytes.len() && bytes[i] == b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == 0 {
            return Err(Error::format("Embedded NUL in dictionary definition"));
        }
        out.push(bytes[i]);
        i += 1;
    }
    Ok(())
}

fn extract_pos(text: &str) -> &str {
    const LABELS: &[&str] = &[
        "n.",
        "v.",
        "vt.",
        "vi.",
        "adj.",
        "adv.",
        "prep.",
        "pron.",
        "conj.",
        "interj.",
        "noun",
        "verb",
        "adjective",
        "adverb",
    ];
    let bytes = text.as_bytes();
    for (idx, &_) in bytes.iter().enumerate() {
        let ok_before = idx == 0
            || bytes[idx - 1].is_ascii_whitespace()
            || matches!(bytes[idx - 1], b'[' | b'(');
        if !ok_before || !text.is_char_boundary(idx) {
            continue;
        }
        let rest = &text[idx..];
        for &label in LABELS {
            if let Some(after) = rest.strip_prefix(label) {
                let ok_after = after.is_empty()
                    || after.as_bytes()[0].is_ascii_whitespace()
                    || matches!(after.as_bytes()[0], b')' | b']' | b',' | b':');
                if ok_after {
                    return label;
                }
            }
        }
    }
    ""
}
