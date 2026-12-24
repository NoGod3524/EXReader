// SPDX-License-Identifier: MIT

//! Integration tests mirroring `tests/check_dictionary.py`, including dictzip
//! random-access I/O counters, short-read retry, non-RA gzip rejection, and
//! malformed companion rejection.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crc32fast::Hasher as Crc32;
use exreader_core::error::Status;
use exreader_core::source::{ByteSource, MemorySource};
use exreader_dictionary::{Dictionary, DictionaryMatch};
use flate2::{Compress, Compression, FlushCompress, write::GzEncoder};

struct ShortReadSource {
    inner: MemorySource,
    max_step: usize,
    bytes_read: AtomicU64,
}

impl ShortReadSource {
    fn new(data: Vec<u8>, max_step: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: MemorySource::from_vec(data),
            max_step,
            bytes_read: AtomicU64::new(0),
        })
    }
}

impl ByteSource for ShortReadSource {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> exreader_core::error::Result<usize> {
        let cap = buf.len().min(self.max_step);
        let got = self.inner.read_at(offset, &mut buf[..cap])?;
        self.bytes_read.fetch_add(got as u64, Ordering::Relaxed);
        Ok(got)
    }
}

fn build_dictzip(data: &[u8], chunk_len: usize, optional_headers: bool) -> Vec<u8> {
    let mut comp = Compress::new(Compression::default(), false);
    let mut chunks = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let end = (pos + chunk_len).min(data.len());
        let mut out = vec![0u8; chunk_len + 64];
        let before_out = comp.total_out();
        let before_in = comp.total_in();
        let mut consumed = 0usize;
        let mut produced = 0usize;
        while consumed < end - pos {
            let _ = comp
                .compress(
                    &data[pos + consumed..end],
                    &mut out[produced..],
                    FlushCompress::None,
                )
                .expect("compress slice");
            consumed = (comp.total_in() - before_in) as usize;
            produced = (comp.total_out() - before_out) as usize;
        }
        let _ = comp
            .compress(&[], &mut out[produced..], FlushCompress::Full)
            .expect("full flush");
        produced = (comp.total_out() - before_out) as usize;
        out.truncate(produced);
        chunks.push(out);
        pos = end;
    }
    let mut tail = vec![0u8; 64];
    let before_out = comp.total_out();
    let _ = comp
        .compress(&[], &mut tail, FlushCompress::Finish)
        .expect("finish");
    tail.truncate((comp.total_out() - before_out) as usize);

    let mut table = Vec::new();
    table.extend_from_slice(&1u16.to_le_bytes());
    table.extend_from_slice(&(chunk_len as u16).to_le_bytes());
    table.extend_from_slice(&(chunks.len() as u16).to_le_bytes());
    for c in &chunks {
        table.extend_from_slice(&(c.len() as u16).to_le_bytes());
    }
    let mut extra = Vec::new();
    if optional_headers {
        extra.extend_from_slice(b"XY\x03\x00xyz");
    }
    extra.extend_from_slice(b"RA");
    extra.extend_from_slice(&(table.len() as u16).to_le_bytes());
    extra.extend_from_slice(&table);

    let flags: u8 = if optional_headers { 30 } else { 4 };
    let mut out = vec![0x1f, 0x8b, 0x08, flags, 0, 0, 0, 0, 0, 0];
    out.extend_from_slice(&(extra.len() as u16).to_le_bytes());
    out.extend_from_slice(&extra);
    if optional_headers {
        out.extend_from_slice(b"fixture.dict\0comment\0");
        let mut hcrc = Crc32::new();
        hcrc.update(&out);
        out.extend_from_slice(&((hcrc.finalize() & 0xffff) as u16).to_le_bytes());
    }
    for c in &chunks {
        out.extend_from_slice(c);
    }
    out.extend_from_slice(&tail);
    let mut crc = Crc32::new();
    crc.update(data);
    out.extend_from_slice(&crc.finalize().to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

fn build_stardict(
    name: &str,
    entries: &[(&str, &[u8])],
    synonyms: &[(&str, u32)],
    bits: u32,
    sequence: &str,
) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut data = Vec::new();
    let mut idx = Vec::new();
    for &(word, def) in entries {
        idx.extend_from_slice(word.as_bytes());
        idx.push(0);
        if bits == 64 {
            idx.extend_from_slice(&(data.len() as u64).to_be_bytes());
        } else {
            idx.extend_from_slice(&(data.len() as u32).to_be_bytes());
        }
        idx.extend_from_slice(&(def.len() as u32).to_be_bytes());
        data.extend_from_slice(def);
    }
    let mut syn = Vec::new();
    for &(alias, index) in synonyms {
        syn.extend_from_slice(alias.as_bytes());
        syn.push(0);
        syn.extend_from_slice(&index.to_be_bytes());
    }
    let seq_line = if sequence.is_empty() {
        String::new()
    } else {
        format!("sametypesequence={sequence}\n")
    };
    let ifo = format!(
        "StarDict's dict ifo file\nversion=3.0.0\nbookname={name}\nwordcount={}\nidxfilesize={}\nidxoffsetbits={bits}\nsynwordcount={}\n{seq_line}",
        entries.len(),
        idx.len(),
        synonyms.len()
    );
    (ifo.into_bytes(), idx, syn, data)
}

#[test]
fn stardict_dictzip_short_reads_and_io_counters() {
    let defs: Vec<(String, Vec<u8>)> = (0..26)
        .map(|i| {
            let w = format!("{}word", (b'a' + i as u8) as char);
            let d = format!("v. entry {i}\n{}", "long text ".repeat(i * 5 + 1));
            (w, d.into_bytes())
        })
        .collect();
    let refs: Vec<(&str, &[u8])> = defs
        .iter()
        .map(|(w, d)| (w.as_str(), d.as_slice()))
        .collect();
    let (ifo, idx, _syn, raw_data) = build_stardict("ra-test", &refs, &[], 64, "m");
    let dz = build_dictzip(&raw_data, 97, true);
    let src = ShortReadSource::new(dz, 7);
    let dict = Dictionary::open_stardict_sources(&ifo, &idx, None, src.clone(), true).unwrap();
    assert_eq!(dict.info().wordcount, 26);
    assert_eq!(dict.info().idxoffsetbits, 64);
    assert_eq!(dict.info().chunk_length, 97);
    assert_eq!(dict.io().blocks_inflated, 0);

    let mut offset = 0usize;
    for (word, def) in &defs {
        let before = dict.io();
        let res = Dictionary::query(&[&dict], word, 32).unwrap();
        let after = dict.io();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].definition.as_bytes(), def.as_slice());
        assert_eq!(res[0].part_of_speech, "v.");
        assert_eq!(res[0].match_kind, DictionaryMatch::Exact);
        let expected_blocks = ((offset + def.len() - 1) / 97 - offset / 97 + 1) as u64;
        assert_eq!(
            after.blocks_inflated - before.blocks_inflated,
            expected_blocks
        );
        assert!(after.bytes_inflated - before.bytes_inflated <= expected_blocks * 97);
        assert!(after.compressed_bytes_read > before.compressed_bytes_read);
        offset += def.len();
    }
    assert!(src.bytes_read.load(Ordering::Relaxed) >= dict.io().compressed_bytes_read);
}

#[test]
fn non_ra_gzip_rejected_and_malformed_cases() {
    let entries = [("a", b"meaning".as_slice())];
    let (ifo, idx, syn, data) = build_stardict("bad", &entries, &[("alias", 0)], 32, "m");

    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&data).unwrap();
    let plain_gz = gz.finish().unwrap();
    let err = Dictionary::open_stardict_sources(
        &ifo,
        &idx,
        Some(&syn),
        Arc::new(MemorySource::from_vec(plain_gz)),
        true,
    )
    .unwrap_err();
    assert_eq!(err.status, Status::Unsupported);

    // Header CRC corruption.
    let mut bad_crc = build_dictzip(&data, 97, true);
    bad_crc[4] ^= 1;
    assert_eq!(
        Dictionary::open_stardict_sources(
            &ifo,
            &idx,
            Some(&syn),
            Arc::new(MemorySource::from_vec(bad_crc)),
            true,
        )
        .unwrap_err()
        .status,
        Status::Format
    );

    // Missing RA subfield (renamed to ZZ, without FHCRC masking it).
    let dz_no_crc = build_dictzip(&data, 97, false);
    let pos = dz_no_crc.windows(2).position(|w| w == b"RA").unwrap();
    let mut no_ra = dz_no_crc;
    no_ra[pos] = b'Z';
    no_ra[pos + 1] = b'Z';
    assert_eq!(
        Dictionary::open_stardict_sources(
            &ifo,
            &idx,
            Some(&syn),
            Arc::new(MemorySource::from_vec(no_ra)),
            true,
        )
        .unwrap_err()
        .status,
        Status::Unsupported
    );

    // Corrupt compressed body fails lazily on demand.
    let mut corrupt = build_dictzip(&data, 97, true);
    let body_start = corrupt.windows(8).position(|w| w == b"comment\0").unwrap() + 10;
    corrupt[body_start] = 0xff;
    let d = Dictionary::open_stardict_sources(
        &ifo,
        &idx,
        Some(&syn),
        Arc::new(MemorySource::from_vec(corrupt)),
        true,
    )
    .unwrap();
    assert_eq!(
        Dictionary::query(&[&d], "a", 8).unwrap_err().status,
        Status::Format
    );

    // Invalid UTF-8 headword returns Encoding.
    let mut bad_utf8_idx = idx.clone();
    bad_utf8_idx[0] = 0xff;
    assert_eq!(
        Dictionary::open_stardict_sources(
            &ifo,
            &bad_utf8_idx,
            Some(&syn),
            Arc::new(MemorySource::from_vec(data)),
            false,
        )
        .unwrap_err()
        .status,
        Status::Encoding
    );
}

#[test]
fn stages_unicode_fold_markup_typed_and_dictd() {
    let entries = [
        ("a", b"first".as_slice()),
        ("B", b"upper".as_slice()),
        ("b", b"lower".as_slice()),
        ("b", b"duplicate".as_slice()),
        ("bc", b"prefix".as_slice()),
        ("Stra\u{00df}e", b"n. road".as_slice()),
        (
            "\u{03a3}\u{03af}\u{03c3}\u{03c5}\u{03c6}\u{03bf}\u{03c2}",
            b"n. myth".as_slice(),
        ),
    ];
    let (ifo, idx, syn, data) = build_stardict("order", &entries, &[("b", 0), ("bcx", 1)], 32, "m");
    let d = Dictionary::open_stardict_sources(
        &ifo,
        &idx,
        Some(&syn),
        Arc::new(MemorySource::from_vec(data)),
        false,
    )
    .unwrap();

    let r_b = Dictionary::query(&[&d], "b", 10).unwrap();
    assert_eq!(
        r_b.iter()
            .map(|x| x.definition.as_str())
            .collect::<Vec<_>>(),
        vec!["lower", "duplicate"]
    );
    assert_eq!(Dictionary::query(&[&d], "bcx", 10).unwrap()[0].word, "B");
    assert_eq!(
        Dictionary::query(&[&d], "bcx", 10).unwrap()[0].match_kind,
        DictionaryMatch::Synonym
    );
    assert_eq!(Dictionary::query(&[&d], "A", 10).unwrap()[0].word, "a");
    assert_eq!(
        Dictionary::query(&[&d], "STRASSE", 10).unwrap()[0].match_kind,
        DictionaryMatch::Folded
    );
    assert_eq!(
        Dictionary::query(
            &[&d],
            "\u{03a3}\u{038a}\u{03a3}\u{03a5}\u{03a6}\u{039f}\u{03a3}",
            10
        )
        .unwrap()[0]
            .match_kind,
        DictionaryMatch::Folded
    );
    assert_eq!(Dictionary::query(&[&d], "", 10).unwrap(), []);
    assert_eq!(Dictionary::query(&[&d], "missing", 10).unwrap(), []);

    // HTML markup flattening and per-entry typed fields skipping binary media.
    let (ifo_h, idx_h, _, data_h) = build_stardict(
        "markup",
        &[("hello", b"<p>n. hello &amp; world</p><li>one</li><br>two")],
        &[],
        32,
        "h",
    );
    let dh = Dictionary::open_stardict_sources(
        &ifo_h,
        &idx_h,
        None,
        Arc::new(MemorySource::from_vec(data_h)),
        false,
    )
    .unwrap();
    let rh = Dictionary::query(&[&dh], "hello", 8).unwrap();
    assert_eq!(rh[0].definition, "n. hello & world\n• one\ntwo");
    assert_eq!(rh[0].part_of_speech, "n.");

    let (ifo_t, idx_t, _, data_t) = build_stardict(
        "typed",
        &[("hello", b"tphonetic\0mmeaning\nline\0W\0\0\0\x03abc")],
        &[],
        32,
        "",
    );
    let dt = Dictionary::open_stardict_sources(
        &ifo_t,
        &idx_t,
        None,
        Arc::new(MemorySource::from_vec(data_t)),
        false,
    )
    .unwrap();
    assert_eq!(
        Dictionary::query(&[&dt], "hello", 8).unwrap()[0].definition,
        "phonetic\nmeaning\nline"
    );

    // dictd format with dictzip.
    let dictd_data = b"v. begin\n  next linen. end";
    let dictd_index = b"alpha\tA\tT\nzulu\tT\tH\n";
    let dd = Dictionary::open_dictd_source(
        "dictd",
        dictd_index,
        Arc::new(MemorySource::from_vec(build_dictzip(dictd_data, 97, false))),
        true,
    )
    .unwrap();
    assert_eq!(dd.info().version, "dictd");
    assert_eq!(dd.info().wordcount, 2);
    assert_eq!(
        Dictionary::query(&[&dd], "alpha", 8).unwrap()[0].definition,
        "v. begin\n  next lin"
    );
    assert_eq!(
        Dictionary::query(&[&dd], "zulu", 8).unwrap()[0].definition,
        "en. end"
    );
    assert_eq!(
        Dictionary::query(&[&dd], "ALPHA", 8).unwrap()[0].match_kind,
        DictionaryMatch::Folded
    );
    assert_eq!(
        Dictionary::query(&[&dd], "zul", 8).unwrap()[0].match_kind,
        DictionaryMatch::Prefix
    );
    assert_eq!(
        Dictionary::open_dictd_source(
            "bad",
            b"alpha\t?\tB\n",
            Arc::new(MemorySource::from_vec(dictd_data.to_vec())),
            false,
        )
        .unwrap_err()
        .status,
        Status::Format
    );
}
