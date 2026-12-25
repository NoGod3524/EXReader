// SPDX-License-Identifier: MIT

//! Integration tests for bounded publication indexing, snapshot search, and content anchors.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use exreader_core::document::Document;
use exreader_core::error::{Control, Error, Format, Status};
use exreader_core::fixed::AnchorState;
use exreader_core::text::Direction;
use exreader_reflow::layout::TextPosition;
use exreader_reflow::pager::{
    INDEX_IGNORE_DIACRITICS, IndexCursor, Part, Publication, RangeUnit, SEARCH_CASE_SENSITIVE,
    SEARCH_WHOLE_WORD, SearchResult, TextRange,
};

fn sample_parts() -> Vec<Part> {
    vec![
        Part {
            id: "a".into(),
            path: "a.txt".into(),
            linear: true,
        },
        Part {
            id: "aux".into(),
            path: "aux.txt".into(),
            linear: false,
        },
        Part {
            id: "b".into(),
            path: "b.txt".into(),
            linear: true,
        },
    ]
}

fn make_pub(bodies: [String; 3], loads: Arc<AtomicUsize>, fail: Arc<AtomicBool>) -> Publication {
    let loader = Arc::new(move |part: usize| {
        loads.fetch_add(1, Ordering::SeqCst);
        if fail.load(Ordering::SeqCst) {
            return Err(Error::io("injected load error"));
        }
        let doc = exreader_formats::open_memory(Format::Txt, bodies[part].as_bytes())?;
        Ok(Arc::new(doc))
    });
    Publication::create("sample", sample_parts(), Direction::Ltr, loader, None).unwrap()
}

fn sample_bodies() -> [String; 3] {
    [
        "aba ababa Cat cat scatter cat2 cat_cat CAFÉ café cafe\u{0301} 年的的的寶玉宝玉 𠮷😀 Åå Ðð ×÷ Μμ İı Straße STRASSE 2026 12026 tail".into(),
        "aba auxiliary 寶玉".into(),
        "head aba cat 的的寶玉 CAFÉ cafe\u{0301} end".into(),
    ]
}

fn compare_linear_and_indexed(p: &Publication, q: &str, flags: u32, batch: usize) {
    let mut linear = Vec::new();
    let ln = p
        .search_all_visit(q, flags, None, |hit| {
            linear.push(hit);
            Ok(true)
        })
        .unwrap();
    assert_eq!(ln, linear.len());

    let mut indexed = Vec::new();
    let mut cursor = IndexCursor::default();
    let mut total = 0usize;
    loop {
        let n = p
            .index_search(q, flags, &mut cursor, batch, None, |hit| {
                indexed.push(hit);
                Ok(true)
            })
            .unwrap();
        total += n;
        if cursor.done {
            break;
        }
    }
    assert_eq!(total, indexed.len());
    assert_eq!(linear, indexed, "mismatch for query={q:?} flags={flags}");
}

#[test]
fn publication_index_equivalence_accents_bounds_and_persistence() {
    let loads = Arc::new(AtomicUsize::new(0));
    let fail = Arc::new(AtomicBool::new(false));
    let p = make_pub(sample_bodies(), Arc::clone(&loads), Arc::clone(&fail));

    let queries = [
        "aba",
        "ababa",
        "cat",
        "Cat",
        "café",
        "CAFÉ",
        "cafe\u{0301}",
        "寶玉",
        "宝玉",
        "的",
        "的的",
        "𠮷😀",
        "å",
        "ð",
        "μ",
        "ı",
        "strasse",
        "2026",
        "tailhead",
        "missing",
    ];
    for q in queries {
        for flags in 0..4 {
            compare_linear_and_indexed(&p, q, flags, 2);
        }
    }
    assert_eq!(loads.load(Ordering::SeqCst), 2);

    // Tight 512-byte budget + UTF-8 continuation rounding.
    let big_body = "的的寶玉 ababa Cat cafe\u{0301} ".repeat(900);
    let loads2 = Arc::new(AtomicUsize::new(0));
    let p2 = make_pub(
        [big_body.clone(), "ignored".into(), big_body],
        Arc::clone(&loads2),
        Arc::new(AtomicBool::new(false)),
    );
    let stats = p2.index_build(512, 0, None).unwrap();
    assert!(stats.memory_bytes <= 512 && stats.peak_memory_bytes <= 512);
    compare_linear_and_indexed(&p2, "的的", 0, 1);
    compare_linear_and_indexed(&p2, "寶玉", SEARCH_WHOLE_WORD, 3);
    compare_linear_and_indexed(&p2, "cafe\u{0301}", SEARCH_WHOLE_WORD, 19);

    let mut cursor = IndexCursor {
        next: TextPosition { part: 0, offset: 1 },
        done: false,
    };
    let n = p2
        .index_search("的", 0, &mut cursor, 1, None, |_| Ok(true))
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(cursor.next.offset, 4);

    // Accents
    let p_acc = make_pub(
        [
            "café CAFÉ cafe\u{0301} CAFE Éé Àà Çç Ùù Ýý ÿ ø æ ß".into(),
            String::new(),
            "CAFÉ".into(),
        ],
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let mut hits: Vec<SearchResult> = Vec::new();
    let mut c = IndexCursor::default();
    let n = p_acc
        .index_search("cafe", INDEX_IGNORE_DIACRITICS, &mut c, 0, None, |h| {
            hits.push(h);
            Ok(true)
        })
        .unwrap();
    assert_eq!(n, 5);
    assert_eq!(hits[0].length, 5);
    assert_eq!(hits[2].length, 6);

    let mut c = IndexCursor::default();
    let n = p_acc
        .index_search(
            "cafe",
            INDEX_IGNORE_DIACRITICS | SEARCH_CASE_SENSITIVE,
            &mut c,
            0,
            None,
            |_| Ok(true),
        )
        .unwrap();
    assert_eq!(n, 2);

    let mut c = IndexCursor::default();
    let n = p_acc
        .index_search(
            "cafe",
            INDEX_IGNORE_DIACRITICS | SEARCH_WHOLE_WORD,
            &mut c,
            0,
            None,
            |_| Ok(true),
        )
        .unwrap();
    assert_eq!(n, 5);

    // Persistence + CRC check + same-path overwrite + failed load preserves existing index.
    let dir = tempfile::tempdir().unwrap();
    let idx_path = dir.path().join("pub.idx");

    let l_save = Arc::new(AtomicUsize::new(0));
    let p_save = make_pub(
        sample_bodies(),
        Arc::clone(&l_save),
        Arc::new(AtomicBool::new(false)),
    );
    let s1 = p_save.index_build(2048, 1, None).unwrap();
    assert_eq!(s1.indexed_parts, 1);
    assert!(!s1.complete);
    p_save.index_save(&idx_path, "source-v1", None).unwrap();

    let l_load = Arc::new(AtomicUsize::new(0));
    let p_load = make_pub(
        sample_bodies(),
        Arc::clone(&l_load),
        Arc::new(AtomicBool::new(false)),
    );
    let s_loaded = p_load
        .index_load(&idx_path, "source-v1", 512, None)
        .unwrap();
    assert_eq!(l_load.load(Ordering::SeqCst), 0);
    assert_eq!(s_loaded.indexed_parts, 1);
    let s_done = p_load.index_build(512, 0, None).unwrap();
    assert_eq!(l_load.load(Ordering::SeqCst), 1);
    assert!(s_done.complete);
    p_load.index_save(&idx_path, "source-v1", None).unwrap();

    let l_load2 = Arc::new(AtomicUsize::new(0));
    let p_load2 = make_pub(
        sample_bodies(),
        Arc::clone(&l_load2),
        Arc::new(AtomicBool::new(false)),
    );
    let s_loaded2 = p_load2
        .index_load(&idx_path, "source-v1", 512, None)
        .unwrap();
    assert_eq!(l_load2.load(Ordering::SeqCst), 0);
    assert!(s_loaded2.complete);
    p_load2.index_save(&idx_path, "source-v1", None).unwrap();

    let err = p_load2
        .index_load(&idx_path, "source-v2", 512, None)
        .unwrap_err();
    assert_eq!(err.status, Status::Format);
    let mut cur = IndexCursor::default();
    let n = p_load2
        .index_search("aba", 0, &mut cur, 0, None, |_| Ok(true))
        .unwrap();
    assert_eq!(n, 4);

    // Corrupt last byte -> CRC failure.
    let mut raw = std::fs::read(&idx_path).unwrap();
    *raw.last_mut().unwrap() ^= 0xFF;
    std::fs::write(&idx_path, raw).unwrap();
    let err = p_load2
        .index_load(&idx_path, "source-v1", 512, None)
        .unwrap_err();
    assert_eq!(err.status, Status::Format);
}

#[test]
fn publication_index_cancellation_rolls_back_partial_part() {
    let large = "x".repeat(50_000);
    let p = make_pub(
        [large.clone(), "ignored".into(), "finish".into()],
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let ticks = AtomicUsize::new(5);
    let cancel = || ticks.fetch_sub(1, Ordering::SeqCst) <= 1;
    let ctrl = Control::with_cancel(&cancel);
    let err = p.index_build(0, 0, Some(&ctrl)).unwrap_err();
    assert_eq!(err.status, Status::Cancelled);
    let st = p.index_info();
    assert_eq!(st.indexed_parts, 0);
    assert_eq!(st.text_bytes, 0);
    assert!(st.memory_bytes <= 512);

    let st = p.index_build(0, 0, None).unwrap();
    assert!(st.complete);
    compare_linear_and_indexed(&p, &large, SEARCH_WHOLE_WORD, 0);
}

#[test]
fn content_anchors_and_range_expansion() {
    let body = "Hello world. Next sentence!\n\nLast paragraph.";
    let loader = Arc::new(
        move |part: usize| -> exreader_core::error::Result<Arc<Document>> {
            let s = if part == 0 { body } else { "second chapter" };
            Ok(Arc::new(exreader_formats::open_memory(
                Format::Txt,
                s.as_bytes(),
            )?))
        },
    );
    let parts = vec![
        Part {
            id: "first".into(),
            path: "first.txt".into(),
            linear: true,
        },
        Part {
            id: "second".into(),
            path: "second.txt".into(),
            linear: true,
        },
    ];
    let p = Publication::create("ranges", parts, Direction::Ltr, loader, None).unwrap();

    let expanded = p
        .range_expand_cross(
            TextRange {
                start: TextPosition { part: 0, offset: 7 },
                end: TextPosition { part: 1, offset: 3 },
            },
            RangeUnit::Word,
            None,
        )
        .unwrap();
    assert_eq!(expanded.start, TextPosition { part: 0, offset: 6 });
    assert_eq!(expanded.end, TextPosition { part: 1, offset: 6 });

    let r = TextRange {
        start: TextPosition { part: 0, offset: 6 },
        end: TextPosition { part: 1, offset: 6 },
    };
    let anchor = p.anchor_from_range(r, None).unwrap();
    let m = p.range_from_anchor(&anchor, None).unwrap();
    assert_eq!(m.state, AnchorState::Found);
    assert_eq!(m.range, Some(r));
}
