// SPDX-License-Identifier: MIT
//! Whole-word search follows the publication projection, independently of selection ranges.
use std::sync::Arc;

use exreader_core::{error::Format, text::Direction};
use exreader_reflow::pager::{
    IndexCursor, Part, Publication, SEARCH_CASE_SENSITIVE, SEARCH_WHOLE_WORD, SearchResult,
};

fn publication(text: String) -> Publication {
    let part = Part {
        id: "one".into(),
        path: "one.txt".into(),
        linear: true,
    };
    Publication::create(
        "words",
        vec![part],
        Direction::Ltr,
        Arc::new(move |_| {
            exreader_formats::open_memory(Format::Txt, text.as_bytes()).map(Arc::new)
        }),
        None,
    )
    .unwrap()
}

fn check_hits(book: &Publication, query: &str, flags: u32, offsets: &[usize]) {
    let expected: Vec<_> = offsets
        .iter()
        .map(|&offset| SearchResult {
            part: 0,
            offset,
            length: query.len(),
        })
        .collect();
    let mut hits = Vec::new();
    let count = book
        .search_all_visit(query, flags, None, |hit| {
            hits.push(hit);
            Ok(true)
        })
        .unwrap();
    assert_eq!(hits, expected, "query={query:?} flags={flags}");
    assert_eq!(count, expected.len());
    assert_eq!(
        book.search_from(0, 0, query, flags, None).unwrap(),
        expected.first().copied()
    );

    let mut indexed = Vec::new();
    book.index_search(query, flags, &mut IndexCursor::default(), 32, None, |hit| {
        indexed.push(hit);
        Ok(true)
    })
    .unwrap();
    assert_eq!(indexed, expected, "index query={query:?} flags={flags}");
}

#[test]
fn publication_word_classes_match_at_both_edges() {
    for (query, joins) in [
        ("か", true),
        ("カ", true),
        ("€", true),
        ("_", true),
        ("😀", true),
        ("１", false),
        ("µ", false),
        ("ª", false),
        ("×", false),
        ("÷", false),
        ("本", false),
        ("𠀀", false),
        ("—", false),
        ("，", false),
    ] {
        let text = format!("{query}x x{query} x{query}x {query}");
        let all: Vec<_> = text
            .match_indices(query)
            .map(|(offset, _)| offset)
            .collect();
        assert_eq!(all.len(), 4);
        let book = publication(text);
        for flags in [0, SEARCH_CASE_SENSITIVE] {
            check_hits(&book, query, flags, &all);
            check_hits(
                &book,
                query,
                flags | SEARCH_WHOLE_WORD,
                if joins { &all[3..] } else { &all },
            );
        }
    }
}

#[test]
fn mixed_queries_use_the_actual_first_and_last_scalars() {
    let text = "€100 100€ 100 か100 100か １100µ";
    let book = publication(text.into());
    for flags in [SEARCH_WHOLE_WORD, SEARCH_WHOLE_WORD | SEARCH_CASE_SENSITIVE] {
        check_hits(
            &book,
            "100",
            flags,
            &["€100 100€ ".len(), text.rfind("100").unwrap()],
        );
        check_hits(&book, "€100", flags, &[0]);
        check_hits(&book, "100€", flags, &["€100 ".len()]);
    }
}
