// SPDX-License-Identifier: MIT
//! C SDK posting offsets and the Rust plain-text comparison differ for CJK.
use exreader_core::{
    error::{Control, Format, Status},
    text::Direction,
};
use exreader_reflow::pager::{
    INDEX_IGNORE_DIACRITICS, IndexCursor, Part, Publication, SEARCH_CASE_SENSITIVE,
    SEARCH_WHOLE_WORD,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn book(text: &str) -> (Publication, Arc<AtomicUsize>) {
    let loads = Arc::new(AtomicUsize::new(0));
    let count = loads.clone();
    let text = text.to_owned();
    let publication = Publication::create(
        "test",
        vec![Part {
            id: "one".into(),
            path: "one.txt".into(),
            linear: true,
        }],
        Direction::Ltr,
        Arc::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            exreader_formats::open_memory(Format::Txt, text.as_bytes()).map(Arc::new)
        }),
        None,
    )
    .unwrap();
    (publication, loads)
}

fn sdk_hits(p: &Publication, query: &str, flags: u32, limit: usize) -> Vec<(usize, usize)> {
    let mut cursor = IndexCursor::default();
    let mut hits = Vec::new();
    while !cursor.done {
        let start = hits.len();
        let n = p
            .index_search_sdk(query, flags, &mut cursor, limit, None, |hit| {
                hits.push((hit.offset, hit.length));
                Ok(true)
            })
            .unwrap();
        assert_eq!(n, hits.len() - start);
        assert!(limit == 0 || n <= limit);
        if !cursor.done {
            assert!(n > 0);
            assert_eq!(cursor.next.offset, hits.last().unwrap().0 + 1);
        }
    }
    hits
}

#[test]
fn only_unmarked_cjk_needles_use_posting_offsets() {
    let (p, loads) = book("\u{301}甲乙\u{301}.甲\u{301}乙.甲乙.");
    p.index_build(8192, 0, None).unwrap();
    let plain = [(2, 8), (11, 8), (20, 6)];
    let positional = [(2, 6), (20, 6)];
    for extra in [
        0,
        SEARCH_WHOLE_WORD,
        SEARCH_CASE_SENSITIVE,
        SEARCH_CASE_SENSITIVE | SEARCH_WHOLE_WORD,
    ] {
        let flags = INDEX_IGNORE_DIACRITICS | extra;
        for batch in [0, 1, 2, 5] {
            assert_eq!(sdk_hits(&p, "甲乙", flags, batch), positional);
            assert_eq!(sdk_hits(&p, "甲乙", extra, batch), positional);
            for q in ["\u{301}甲乙", "甲\u{301}乙", "甲乙\u{301}"] {
                assert_eq!(sdk_hits(&p, q, flags, batch), plain);
            }
        }
        let mut hits = Vec::new();
        p.index_search(
            "甲乙",
            flags,
            &mut IndexCursor::default(),
            0,
            None,
            |hit| {
                hits.push((hit.offset, hit.length));
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(hits, plain);
    }
    assert_eq!(loads.load(Ordering::SeqCst), 1);
}

#[test]
fn persisted_block_bounds_control_the_transition_to_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.idx");
    // The 512-byte writer has room for 15 single-post scalars. At prefix
    // length 13 the mark is the last scalar of this block, at 14 it is not.
    for (prefix, expected) in [(13, vec![]), (14, vec![(14, 10)])] {
        let text = format!("{}甲\u{301}乙\u{301}.", ".".repeat(prefix));
        let (source, _) = book(&text);
        source.index_build(512, 0, None).unwrap();
        source.index_save(&path, "r", None).unwrap();
        for limit in [512, 1_000_000] {
            let (loaded, loads) = book("unavailable");
            let stats = loaded.index_load(&path, "r", limit, None).unwrap();
            assert!(stats.peak_memory_bytes <= limit);
            let mut cursor = IndexCursor::default();
            let stopped = Control {
                cancelled: Some(&|| true),
                progress: None,
            };
            let error = loaded
                .index_search_sdk("甲乙", 4, &mut cursor, 1, Some(&stopped), |_| Ok(true))
                .unwrap_err();
            assert_eq!(error.status, Status::Cancelled);
            assert_eq!(cursor, IndexCursor::default());
            assert_eq!(sdk_hits(&loaded, "甲乙", 4, 1), expected);
            assert_eq!(sdk_hits(&loaded, "甲", 4, 1), [(prefix, 3)]);
            assert_eq!(loads.load(Ordering::SeqCst), 0);
        }
    }
    // Read large postings directly from disk with a one-page workspace.
    let text = format!("{}𠮷甲\u{301}.", ".".repeat(4600));
    let (source, _) = book(&text);
    source.index_build(100_000, 0, None).unwrap();
    source.index_save(&path, "r", None).unwrap();
    let (loaded, loads) = book("");
    loaded.index_load(&path, "r", 512, None).unwrap();
    assert_eq!(sdk_hits(&loaded, "𠮷甲", 4, 1), [(4600, 7)]);
    assert_eq!(loads.load(Ordering::SeqCst), 0);
}

#[test]
fn text_only_legacy_index_uses_its_rebuilt_postings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.idx");
    let text = "甲乙\u{301}.甲\u{301}乙.";
    let mut directory = 1u64.to_le_bytes().to_vec();
    directory.extend(b"\xffone\xffone.txt\xff\x01\xff");
    let hash = directory
        .into_iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
    let mut bytes = b"EXRIDX01".to_vec();
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(hash.to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    for field in [1u64, 1, text.len() as u64] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.push(b'r');
    bytes.extend(32u64.to_le_bytes());
    bytes.extend((text.len() as u64).to_le_bytes());
    bytes.extend(crc32fast::hash(text.as_bytes()).to_le_bytes());
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(u64::MAX.to_le_bytes());
    bytes.extend(text.as_bytes());
    bytes.extend(crc32fast::hash(&bytes).to_le_bytes());
    std::fs::write(&path, bytes).unwrap();
    let (p, loads) = book("");
    p.index_load(&path, "r", 512, None).unwrap();
    assert_eq!(sdk_hits(&p, "甲乙", 4, 1), [(0, 6)]);
    assert_eq!(loads.load(Ordering::SeqCst), 0);
}
