// SPDX-License-Identifier: MIT

//! Integration tests for ISO-BMFF metadata, cover art, Nero `chpl`, and
//! QuickTime text chapters mirroring `tests/test_m4b_metadata.c`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use exreader_audio::{Audio, AudioInput, AudioTrack, M4bInspection, UNKNOWN_FRAMES};
use exreader_core::error::{Control, Result, Status};
use exreader_core::source::{ByteSource, MemorySource};

const DC: &str = "http://purl.org/dc/terms/";

fn repo_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
}

fn push_be(buf: &mut Vec<u8>, v: u64, n: usize) {
    for i in (0..n).rev() {
        buf.push(((v >> (8 * i)) & 0xff) as u8);
    }
}

fn make_box(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    push_be(&mut out, (8 + body.len()) as u64, 4);
    out.extend_from_slice(&kind);
    out.extend_from_slice(body);
    out
}

fn ilst_item(kind: [u8; 4], encoding: u32, data: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    push_be(&mut payload, u64::from(encoding), 4);
    push_be(&mut payload, 0, 4);
    payload.extend_from_slice(data);
    let data_box = make_box(*b"data", &payload);
    make_box(kind, &data_box)
}

fn make_chpl(version: u8, collision: bool, invalid_utf8: bool) -> Vec<u8> {
    let mut out = Vec::new();
    push_be(&mut out, u64::from(version) << 24, 4);
    if version != 0 {
        push_be(&mut out, 0, 4);
    }
    push_be(&mut out, 2, 1);
    push_be(&mut out, 0, 8);
    push_be(&mut out, 3, 1);
    out.extend_from_slice(if invalid_utf8 {
        b"\xff\x80\x80"
    } else {
        b"One"
    });
    push_be(&mut out, if collision { 1 } else { 100_000_000 }, 8);
    push_be(&mut out, 3, 1);
    out.extend_from_slice(b"Two");
    out
}

fn make_movie(
    items: Option<&[u8]>,
    chpl: Option<&[u8]>,
    version: u8,
    duration: u64,
    scale: u32,
) -> Vec<u8> {
    let mut mvhd = Vec::new();
    push_be(&mut mvhd, u64::from(version) << 24, 4);
    push_be(&mut mvhd, 0, if version != 0 { 8 } else { 4 });
    push_be(&mut mvhd, 0, if version != 0 { 8 } else { 4 });
    push_be(&mut mvhd, u64::from(scale), 4);
    push_be(&mut mvhd, duration, if version != 0 { 8 } else { 4 });
    let mut body = make_box(*b"mvhd", &mvhd);
    let mut udta = Vec::new();
    if let Some(it) = items {
        let mut meta = vec![0u8; 4];
        meta.extend_from_slice(&make_box(*b"ilst", it));
        udta.extend_from_slice(&make_box(*b"meta", &meta));
    }
    if let Some(ch) = chpl {
        udta.extend_from_slice(&make_box(*b"chpl", ch));
    }
    body.extend_from_slice(&make_box(*b"udta", &udta));
    make_box(*b"moov", &body)
}

fn wrap_book(moov: &[u8]) -> Vec<u8> {
    let mut b = make_box(*b"ftyp", b"M4B \0\0\0\0");
    b.extend_from_slice(moov);
    b
}

struct SparseSource {
    first: Vec<u8>,
    last: Vec<u8>,
    tail: u64,
    size: u64,
    short_reads: bool,
    fail: AtomicBool,
    bytes_read: AtomicUsize,
}

impl ByteSource for SparseSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        if self.fail.load(Ordering::Relaxed) {
            return Ok(0);
        }
        let max_n = if self.short_reads {
            buf.len().min(7)
        } else {
            buf.len()
        };
        let (slice, local) = if (offset as usize) < self.first.len() {
            (&self.first, offset as usize)
        } else if !self.last.is_empty() && offset >= self.tail {
            (&self.last, (offset - self.tail) as usize)
        } else {
            return Ok(0);
        };
        if local >= slice.len() {
            return Ok(0);
        }
        let n = max_n.min(slice.len() - local);
        buf[..n].copy_from_slice(&slice[local..local + n]);
        self.bytes_read.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    }
}

fn find_box_body(buf: &[u8], tag: [u8; 4], mut occurrence: usize) -> usize {
    for i in 4..=buf.len() - 4 {
        if buf[i..i + 4] == tag {
            if occurrence == 0 {
                return i + 4;
            }
            occurrence -= 1;
        }
    }
    panic!("box not found: {:?}", std::str::from_utf8(&tag));
}

#[test]
fn m4b_inspection_metadata_cover_nero_and_large_source() {
    let cover = std::fs::read(repo_fixtures().join("pdf-images").join("baseline.jpg")).unwrap();
    let mut items = Vec::new();
    items.extend_from_slice(&ilst_item(*b"\xa9nam", 1, "Book 中😀".as_bytes()));
    let author_u16 = [0x4e, 0x2d, 0xd8, 0x3d, 0xde, 0x00];
    items.extend_from_slice(&ilst_item(*b"\xa9ART", 2, &author_u16));
    items.extend_from_slice(&ilst_item(*b"\xa9ART", 1, b"Other"));
    items.extend_from_slice(&ilst_item(*b"covr", 13, &cover));

    let chpl = make_chpl(1, false, false);
    let moov = make_movie(Some(&items), Some(&chpl), 0, 20_000, 1_000);
    let book = wrap_book(&moov);
    let src = SparseSource {
        first: book.clone(),
        last: Vec::new(),
        tail: 0,
        size: book.len() as u64,
        short_reads: true,
        fail: AtomicBool::new(false),
        bytes_read: AtomicUsize::new(0),
    };
    let ins = M4bInspection::inspect_source(&src, None).unwrap();
    assert!(src.bytes_read.load(Ordering::Relaxed) < 10_000);
    assert_eq!(ins.duration(), 20_000);
    assert_eq!(ins.metadata().len(), 3);
    assert_eq!(ins.metadata()[0].key, format!("{DC}title"));
    assert_eq!(ins.metadata()[0].value, "Book 中😀");
    assert_eq!(ins.metadata()[1].value, "中😀");
    assert_eq!(ins.metadata()[2].value, "Other");
    let cov = ins.cover().unwrap();
    assert_eq!(cov.media_type, "image/jpeg");
    assert_eq!(cov.data, cover);
    assert_eq!(ins.chapters().len(), 2);
    assert_eq!(ins.chapters()[0].parent, None);
    assert_eq!(
        (ins.chapters()[0].start_ms, ins.chapters()[0].end_ms),
        (0, 10_000)
    );
    assert_eq!(ins.chapters()[1].end_ms, 20_000);
    assert_eq!(ins.chapters()[0].title, "One");

    // Feed into Audio timeline
    let audio = Audio::create(
        &AudioInput {
            title: ins.metadata()[0].value.clone(),
            tracks: vec![AudioTrack::new(
                "t",
                "memory:book",
                "audio/mp4",
                ins.duration(),
            )],
            chapters: ins.chapters().to_vec(),
            sync: Vec::new(),
        },
        None,
    )
    .unwrap();
    assert_eq!(audio.title(), "Book 中😀");
    assert_eq!(audio.chapters().len(), 2);

    // 5 GiB sparse mdat
    let moov_big = make_movie(None, None, 1, 20_000, 1_000);
    let mut head = make_box(*b"ftyp", b"M4B \0\0\0\0");
    let payload = 5u64 * 1024 * 1024 * 1024;
    push_be(&mut head, 1, 4);
    head.extend_from_slice(b"mdat");
    push_be(&mut head, payload + 16, 8);
    let big_src = SparseSource {
        first: head,
        last: moov_big.clone(),
        tail: 32 + payload,
        size: 32 + payload + moov_big.len() as u64,
        short_reads: true,
        fail: AtomicBool::new(false),
        bytes_read: AtomicUsize::new(0),
    };
    let ins_big = M4bInspection::inspect_source(&big_src, None).unwrap();
    assert_eq!(ins_big.duration(), 20_000);
    assert!(big_src.bytes_read.load(Ordering::Relaxed) < 1_000);
}

#[test]
fn m4b_inspection_fixture_nero_and_quicktime_fallback() {
    let path = repo_fixtures().join("audio").join("metadata.m4b");
    let ins = M4bInspection::inspect(&path, None).unwrap();
    assert_eq!(ins.duration(), 200);
    assert_eq!(ins.chapters().len(), 2);
    assert!(ins.chapters()[0].id.starts_with("chpl-"));
    assert_eq!(ins.chapters()[0].title, "One");
    assert_eq!(ins.chapters()[1].title, "Two");
    assert_eq!(
        (ins.chapters()[0].start_ms, ins.chapters()[0].end_ms),
        (0, 100)
    );
    assert_eq!(
        (ins.chapters()[1].start_ms, ins.chapters()[1].end_ms),
        (100, 200)
    );
    assert!(ins.cover().is_some());
    assert_eq!(ins.cover().unwrap().media_type, "image/jpeg");

    // Disable chpl box -> falls back to QuickTime text chapter track
    let mut bytes = std::fs::read(&path).unwrap();
    let chpl_at = find_box_body(&bytes, *b"chpl", 0) - 4;
    bytes[chpl_at..chpl_at + 4].copy_from_slice(b"free");
    let qt = M4bInspection::inspect_source(&MemorySource::from_vec(bytes), None).unwrap();
    assert_eq!(qt.chapters().len(), 2);
    assert!(qt.chapters()[0].id.starts_with("qt-00000003-"));
    assert_eq!(qt.chapters()[0].title, "One");
    assert_eq!(qt.chapters()[1].title, "Two");
    assert_eq!(
        (qt.chapters()[0].start_ms, qt.chapters()[0].end_ms),
        (0, 100)
    );
    assert_eq!(
        (qt.chapters()[1].start_ms, qt.chapters()[1].end_ms),
        (100, 200)
    );
}

#[test]
fn m4b_inspection_invalid_keys_freeform_and_truncations() {
    // Unknown duration
    let chpl = make_chpl(0, false, false);
    let moov_unk = make_movie(None, Some(&chpl), 0, u64::from(u32::MAX), 1_000);
    let book_unk = wrap_book(&moov_unk);
    let ins_unk = M4bInspection::inspect_source(&MemorySource::from_vec(book_unk), None).unwrap();
    assert_eq!(ins_unk.duration(), UNKNOWN_FRAMES);
    assert_eq!(ins_unk.chapters()[1].end_ms, UNKNOWN_FRAMES);

    // Every prefix truncation rejected
    let moov = make_movie(None, Some(&chpl), 0, 20_000, 1_000);
    let book = wrap_book(&moov);
    for i in 0..book.len() {
        let slice = MemorySource::copy_from_slice(&book[..i]);
        assert!(M4bInspection::inspect_source(&slice, None).is_err());
    }

    // Cancellation
    let stop = || true;
    let ctrl = Control::with_cancel(&stop);
    assert_eq!(
        M4bInspection::inspect_source(&MemorySource::from_vec(book), Some(&ctrl))
            .unwrap_err()
            .status,
        Status::Cancelled
    );

    // Collision / invalid UTF-8 / bad surrogate / >256 items / overflow
    let bad_col = wrap_book(&make_movie(
        None,
        Some(&make_chpl(1, true, false)),
        0,
        20_000,
        1_000,
    ));
    assert_eq!(
        M4bInspection::inspect_source(&MemorySource::from_vec(bad_col), None)
            .unwrap_err()
            .status,
        Status::Format
    );
    let bad_utf8 = wrap_book(&make_movie(
        None,
        Some(&make_chpl(1, false, true)),
        0,
        20_000,
        1_000,
    ));
    assert_eq!(
        M4bInspection::inspect_source(&MemorySource::from_vec(bad_utf8), None)
            .unwrap_err()
            .status,
        Status::Encoding
    );
    let bad_surr = wrap_book(&make_movie(
        Some(&ilst_item(*b"\xa9nam", 2, &[0xd8, 0x00])),
        None,
        0,
        20,
        1_000,
    ));
    assert_eq!(
        M4bInspection::inspect_source(&MemorySource::from_vec(bad_surr), None)
            .unwrap_err()
            .status,
        Status::Encoding
    );
    let mut many = Vec::new();
    for _ in 0..257 {
        many.extend_from_slice(&ilst_item(*b"\xa9nam", 1, b"A"));
    }
    assert_eq!(
        M4bInspection::inspect_source(
            &MemorySource::from_vec(wrap_book(&make_movie(Some(&many), None, 0, 20, 1_000))),
            None
        )
        .unwrap_err()
        .status,
        Status::Limit
    );
    assert_eq!(
        M4bInspection::inspect_source(
            &MemorySource::from_vec(wrap_book(&make_movie(None, None, 1, u64::MAX - 1, 1))),
            None
        )
        .unwrap_err()
        .status,
        Status::Limit
    );

    // keys/mdta + freeform + percent-escaping
    let mut keys = vec![0u8; 4];
    push_be(&mut keys, 4, 4);
    for (sp, name) in [
        (b"mdta", "com.apple.quicktime.title"),
        (b"mdta", "org.example.chapter"),
        (b"abcd", "skip"),
        (b"mdta", "artist"),
    ] {
        push_be(&mut keys, (name.len() + 8) as u64, 4);
        keys.extend_from_slice(sp);
        keys.extend_from_slice(name.as_bytes());
    }
    let mut items = Vec::new();
    items.extend_from_slice(&ilst_item(1u32.to_be_bytes(), 1, b"Title"));
    items.extend_from_slice(&ilst_item(1u32.to_be_bytes(), 1, b"Other"));
    items.extend_from_slice(&ilst_item(
        2u32.to_be_bytes(),
        2,
        &[0x4e, 0x2d, 0xd8, 0x3d, 0xde, 0x00],
    ));
    items.extend_from_slice(&ilst_item(3u32.to_be_bytes(), 1, &[0xff]));
    items.extend_from_slice(&ilst_item(4u32.to_be_bytes(), 21, &[0, 0, 0, 1]));
    items.extend_from_slice(&ilst_item(4u32.to_be_bytes(), 1, b"Author"));

    let mut ff1 = Vec::new();
    ff1.extend_from_slice(&make_box(
        *b"mean",
        &[
            0, 0, 0, 0, b'c', b'o', b'm', b'.', b'a', b'p', b'p', b'l', b'e', b'.', b'i', b'T',
            b'u', b'n', b'e', b's',
        ],
    ));
    ff1.extend_from_slice(&make_box(*b"name", b"\0\0\0\0TITLE"));
    ff1.extend_from_slice(&make_box(*b"data", b"\0\0\0\x01\0\0\0\0Book"));
    items.extend_from_slice(&make_box(*b"----", &ff1));

    let mut ff2 = Vec::new();
    ff2.extend_from_slice(&make_box(*b"mean", b"\0\0\0\0org:foo%"));
    ff2.extend_from_slice(&make_box(*b"name", b"\0\0\0\0tag:name"));
    ff2.extend_from_slice(&make_box(*b"data", b"\0\0\0\x01\0\0\0\0Value"));
    items.extend_from_slice(&make_box(*b"----", &ff2));

    let mut meta = vec![0u8; 4];
    meta.extend_from_slice(&make_box(*b"keys", &keys));
    meta.extend_from_slice(&make_box(*b"ilst", &items));
    let moov_named = make_box(*b"moov", &make_box(*b"meta", &meta));
    let ins_named =
        M4bInspection::inspect_source(&MemorySource::from_vec(wrap_book(&moov_named)), None)
            .unwrap();
    let md = ins_named.metadata();
    assert_eq!(md.len(), 6);
    assert_eq!(md[0].key, format!("{DC}title"));
    assert_eq!(md[1].value, "Other");
    assert_eq!(md[2].key, "mdta:org.example.chapter");
    assert_eq!(md[2].value, "中😀");
    assert_eq!(md[3].key, format!("{DC}creator"));
    assert_eq!(md[4].key, format!("{DC}title"));
    assert_eq!(md[5].key, "----:org%3Afoo%25:tag%3Aname");
}
