// SPDX-License-Identifier: MIT
//! Search tests for a lazy fixed-document provider that fails past its readable pages.
use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Error, Result, Status};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedText, PageAnnotation, RenderOptions, TileRect,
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
