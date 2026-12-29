// SPDX-License-Identifier: MIT
//! Search tests for a lazy fixed-document provider that fails past its readable pages.
use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Error, Result, Status};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedSearchCursor, FixedText, PageAnnotation, RenderOptions, TileRect,
};
use exreader_core::text::{MetadataEntry, SearchOptions, find_mapped};
use std::cell::Cell;

struct Reader<'a> {
    pages: &'a [Option<&'a str>],
    reads: Cell<usize>,
}
impl<'a> Reader<'a> {
    fn new(pages: &'a [Option<&'a str>]) -> Self {
        Self {
            pages,
            reads: Cell::new(0),
        }
    }
}
impl FixedDocument for Reader<'_> {
    fn title(&self) -> &'static str {
        "Lazy reader"
    }
    fn page_count(&self) -> usize {
        self.pages.len()
    }
    fn page_at(&self, _: usize) -> Result<FixedPage> {
        unreachable!()
    }
    fn render(
        &self,
        _: usize,
        _: f64,
        _: &RenderOptions,
        _: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        unreachable!()
    }
    fn render_tile(
        &self,
        _: usize,
        _: f64,
        _: TileRect,
        _: &RenderOptions,
        _: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        unreachable!()
    }
    fn load_text(&self, page: usize, _: Option<&Control<'_>>) -> Result<FixedText> {
        self.reads.set(self.reads.get() + 1);
        let text = self.pages[page].ok_or_else(|| Error::format("Corrupt content"))?;
        FixedText::new(text.into(), vec![], vec![], None)
    }
    fn load_annotations(&self, _: usize, _: Option<&Control<'_>>) -> Result<Vec<PageAnnotation>> {
        unreachable!()
    }
    fn load_metadata(&self, _: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        unreachable!()
    }
}

#[test]
fn repeated_exact_searches_load_at_most_two_pages_per_match() {
    let pages = [Some("abc"); 400];
    let reader = Reader::new(&pages);
    let mut cursor = FixedSearchCursor::default();
    for i in 0..pages.len() {
        let m = cursor.find(&reader, i * 3, "abc", None).unwrap().unwrap();
        assert_eq!((m.start, m.end, m.start_page), (i * 3, i * 3 + 3, i));
    }
    let end = pages.len() * 3;
    assert!(cursor.find(&reader, end, "abc", None).unwrap().is_none());
    assert_eq!(reader.reads.get(), 2 * pages.len());
    reader.reads.set(0);
    assert!(cursor.find(&reader, end, "abc", None).unwrap().is_none());
    assert_eq!(reader.reads.get(), 1);
    assert!(
        cursor
            .find(&reader, usize::MAX, "abc", None)
            .unwrap()
            .is_none()
    );
    reader.reads.set(0);
    let all = reader
        .search_all(0, "abc", SearchOptions::exact(), None)
        .unwrap();
    assert_eq!(all.len(), pages.len());
    assert_eq!(reader.reads.get(), pages.len());
}

#[test]
fn continued_and_fresh_searches_agree_across_empty_pages_and_utf8() {
    let pages = [
        "", "xab", "", "", "cab", "éabc", "", "ab", "c", "ca", "bcafé", "é", "aaaa", "",
    ]
    .map(Some);
    let reader = Reader::new(&pages);
    let mut cursor = FixedSearchCursor::default();
    let first = cursor.find(&reader, 0, "abc", None).unwrap().unwrap();
    assert_eq!(
        (
            first.start_page,
            first.start_offset,
            first.end_page,
            first.end_offset
        ),
        (1, 1, 4, 1)
    );
    assert_eq!(
        cursor.find(&reader, first.end, "a", None).unwrap(),
        reader.search(first.end, "a", None).unwrap()
    );
    for query in ["abc", "a", "aa", "é", "éé", "bcab", "missing"] {
        for overlap in [true, false] {
            let mut offset = 0;
            let mut found = Vec::new();
            loop {
                let hit = cursor.find(&reader, offset, query, None).unwrap();
                assert_eq!(hit, reader.search(offset, query, None).unwrap());
                let Some(m) = hit else { break };
                found.push(m);
                offset = if overlap { m.start + 1 } else { m.end };
            }
            if !overlap {
                assert_eq!(
                    found,
                    reader
                        .search_all(0, query, SearchOptions::exact(), None)
                        .unwrap()
                );
            }
        }
    }
}

#[test]
fn continuation_is_revalidated_and_errors_discard_it() {
    let mut reader = Reader::new(&[Some("abc"), Some(""), Some("abc"), Some("abc")]);
    let mut cursor = FixedSearchCursor::default();
    let m = cursor.find(&reader, 3, "abc", None).unwrap().unwrap();
    assert_eq!(m.start_page, 2);
    reader.pages = &[Some("abcabc"), Some(""), Some(""), Some("abc")];
    let m = cursor.find(&reader, m.end, "abc", None).unwrap().unwrap();
    assert_eq!((m.start, m.start_page), (6, 3));
    reader.pages = &[None, Some(""), Some(""), None];
    assert_eq!(
        cursor.find(&reader, 9, "abc", None).unwrap_err().status,
        Status::Format
    );
    reader.pages = &[None, Some(""), Some(""), Some("abc")];
    assert_eq!(
        cursor.find(&reader, 9, "abc", None).unwrap_err().status,
        Status::Format
    );
    reader.pages = &[Some("abc"), Some("abc")];
    cursor.find(&reader, 3, "abc", None).unwrap();
    let cancelled = Control::with_cancel(&|| true);
    assert_eq!(
        cursor
            .find(&reader, 6, "abc", Some(&cancelled))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    reader.reads.set(0);
    assert!(cursor.find(&reader, 6, "abc", None).unwrap().is_none());
    assert_eq!(reader.reads.get(), 2);
}

#[test]
fn first_result_does_not_require_later_pages() {
    let reader = Reader::new(&[Some("a\u{fb01}bc"), Some("more"), None]);
    let opts = SearchOptions::unicode_insensitive();
    let found = reader
        .search_with_options(0, "FI", opts, None)
        .unwrap()
        .unwrap();
    assert_eq!(
        (found.start, found.end, found.start_page, found.end_offset),
        (1, 4, 0, 4)
    );
    assert_eq!(reader.reads.get(), 1);
    assert_eq!(
        reader
            .search_with_options(0, "missing", opts, None)
            .unwrap_err()
            .status,
        Status::Format
    );
    let at_end = Reader::new(&[Some("Stra\u{df}e"), None]);
    let found = at_end
        .search_with_options(0, "strasse", opts, None)
        .unwrap()
        .unwrap();
    assert_eq!((found.start, found.end), (0, 7));
}
#[test]
fn normalizes_across_empty_pages_and_maps_the_original_bytes() {
    let opts = SearchOptions::unicode_insensitive();
    let reader = Reader::new(&[
        Some("pre Caf"),
        Some("e"),
        Some(""),
        Some("\u{301} plus"),
        None,
    ]);
    let found = reader
        .search_with_options(0, "CAF\u{c9}", opts, None)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            found.start_page,
            found.start_offset,
            found.end_page,
            found.end_offset
        ),
        (0, 4, 3, 2)
    );
    assert_eq!((found.start, found.end), (4, 10));
    assert_eq!(reader.reads.get(), 4);
    let combined = Reader::new(&[Some("e"), Some("\u{301}")]);
    assert_eq!(
        combined.search_with_options(0, "e", opts, None).unwrap(),
        None
    );
    let empty = Reader::new(&[Some(""), Some("")]);
    assert_eq!(
        empty
            .search_with_options(0, "abc", opts, None)
            .unwrap_err()
            .status,
        Status::NoTextLayer
    );
}
#[test]
fn page_boundaries_match_unpaginated_search_at_every_byte_offset() {
    let chunks = [
        Some("\u{4e00}\u{fb01}"),
        Some("a"),
        Some("bc\u{df}"),
        Some(""),
        Some("e"),
        Some("\u{301}A\u{fb01}"),
    ];
    let text = chunks.iter().flatten().copied().collect::<String>();
    let doc = Reader::new(&chunks);
    for opts in [
        SearchOptions::unicode_insensitive(),
        SearchOptions {
            normalize_unicode: false,
            case_sensitive: false,
        },
        SearchOptions {
            normalize_unicode: true,
            case_sensitive: true,
        },
    ] {
        for offset in 0..=text.len() {
            for needle in [
                "abc",
                "FI",
                "fIa",
                "bcss\u{e9}",
                "\u{301}",
                "ss",
                "Af",
                "e",
                "a",
                "no",
            ] {
                let expected = find_mapped(&text, needle, offset, opts, None).unwrap();
                let actual = doc
                    .search_with_options(offset, needle, opts, None)
                    .unwrap()
                    .map(|m| (m.start, m.end));
                assert_eq!(actual, expected, "offset={offset} needle={needle}");
            }
        }
    }
}
#[test]
fn cancellation_wins_even_when_the_provider_returns_a_result_or_error() {
    let opts = SearchOptions::unicode_insensitive();
    for page in [Some("match "), None] {
        let pages = [page];
        let doc = Reader::new(&pages);
        let cancel = || doc.reads.get() > 0;
        assert_eq!(
            doc.search_with_options(0, "match", opts, Some(&Control::with_cancel(&cancel)))
                .unwrap_err()
                .status,
            Status::Cancelled
        );
        assert_eq!(doc.reads.get(), 1);
    }
}
#[test]
fn long_matches_survive_projection_and_page_boundaries() {
    let text = "a".repeat(16386);
    let parts = [Some(text.as_str()), Some("bb")];
    let reader = Reader::new(&parts);
    let needle = "a".repeat(16380) + "b";
    let found = reader
        .search_with_options(0, &needle, SearchOptions::unicode_insensitive(), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            found.start_page,
            found.start_offset,
            found.end_page,
            found.end_offset
        ),
        (0, 6, 1, 1)
    );
}
