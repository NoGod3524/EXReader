# Publication index

`exr_publication_index_*` and the `index_*` methods of `Publication` provide full-text search over the linear parts of a publication. The index is an inverted list in a private temporary file. Its format follows [publication_index.h](../../src/publication_index.h), so that a saved index can be exchanged between the C and the Rust engine.

| Module | Content |
| --- | --- |
| [index.rs](../crates/exreader-reflow/src/pager/index.rs) | Memory budget, building, search loop, public methods |
| [text.rs](../crates/exreader-reflow/src/pager/index/text.rs) | Token keys, word rules, tokenizer, text windows |
| [query.rs](../crates/exreader-reflow/src/pager/index/query.rs) | Candidates from postings, comparison with the text |
| [filter.rs](../crates/exreader-reflow/src/pager/index/filter.rs) | Block filters in memory |
| [persist.rs](../crates/exreader-reflow/src/pager/index/persist.rs) | Save, load and validation |
| [legacy.rs](../crates/exreader-reflow/src/pager/index/legacy.rs) | Files of earlier Rust releases |

## File format

All integers are little-endian `u64`. Hashes are 64-bit FNV-1a.

| Record | Fields |
| --- | --- |
| Header, 64 bytes | Magic `EXRIDX1\0`, revision hash, directory hash, part count, indexed part count, text bytes, file bytes, hash of everything after the header |
| Part, 32 bytes each | Text position, text bytes, first block position, end position. Zero for auxiliary and missing parts |
| Part data | UTF-8 text, then its blocks |
| Block | First scalar offset, last scalar offset, posting count, then up to 4096 postings |
| Posting, 16 bytes | Token key, text offset. Sorted by key, then offset |

Every scalar has a posting. Its key is the code point after removing Latin-1 accents and folding `A-Z` and Latin-1 capitals. The first scalar of a word has a second posting in the same block. Its key is the hash of the folded word without combining marks, with the top bit set. Linear and indexed searches use the same publication word boundaries. Kana, the euro sign and combining marks belong to words. Han characters, fullwidth digits and the Latin-1 range U+00A0–U+00BF (including ¥, ª and µ) separate words.

The workspace size determines the block size. It differs between the engines for budgets below about 64 KiB, and both read blocks of any size up to 4096 postings. With larger budgets the saved files are identical.

The Rust engine has no 2 GiB limit for the file. The C engine rejects larger files.

## Memory

The budget covers a fixed 256 bytes for the handle and a small text window, one workspace of up to 4096 postings, and block filters. An explicit limit starts at 512 bytes. The default is 30% of the indexed text, but at least 512 bytes. A query allocates nothing that depends on the needle.

Filters use only what remains after a full workspace, at about 700 bytes per block. They are rebuilt on load and never saved. A filter records adjacent scalars of its block (three, or two from U+2E80 on) and the first key of every 256 postings.

## Search

1. Skip blocks whose filter excludes one of the adjacent scalars at the start of the needle. A match can continue in the next block, so that filter is consulted as well.
2. Choose the word key for whole words, or else the rarest of the first eight scalars. Read only the pages that can hold its postings. Without a filter, read the complete block, or use binary search on disk if the block exceeds the workspace.
3. Compare each candidate with the text. In a complete block, postings of the neighboring scalars rule out most candidates first. They prove a match on their own if no scalar of the needle shares its key.

Hits are delivered in text order, including overlapping ones. The cursor points one byte after the last delivered start. The index remembers the block of the last stopped search, so that paging does not walk the earlier blocks again. A search indexes missing parts when it reaches them. Errors and cancellation leave the cursor unchanged.

A long repetitive needle in equally repetitive text is compared at every candidate, as in the C engine. This can be slow, but polls for cancellation.

## Loading

A load copies the file to a private temporary file, then checks the header, the content hash, all record bounds and the posting order. It also tokenizes the stored text and compares the result with the postings of each block. An index that would miss or invent hits is therefore rejected with `EXR_FORMAT`. The previous index stays in use after a failure.

`EXRIDX01` files of earlier Rust releases contain the text without postings. They are checked with their CRC-32, and the postings are then built from the stored text. The source is not parsed again. The file itself changes only with the next save, in the current format.

A save computes the hash before it opens the destination. A failure or cancellation after that point leaves an incomplete file, which a load rejects. Hosts that need atomic replacement should save to a new path and rename it.

## CJK queries and ignored diacritics

The C ABI calls `Publication::index_search_sdk`. When `EXR_INDEX_IGNORE_DIACRITICS` is set, the SDK classifies the original needle before removing marks. If every scalar satisfies `is_projection_cjk`, it compares fixed UTF-8 offsets through the last scalar start in the candidate's posting block. A match completed there ends at the last requested scalar. A mismatch there rejects the candidate. If the next requested offset lies beyond that block, the SDK verifies the rest in the stored text and skips combining marks, including trailing ones.

For example, within a block, `甲乙` matches the first six bytes of `甲乙́` and misses `甲́乙`. When `甲` is the final scalar in the block, both matches include the combining mark. A combining mark anywhere in the needle selects ordinary text verification. Whole-word and case-sensitive flags preserve this distinction.

`Publication::index_search` retains the Rust plain-scan behavior and skips marks consistently across block boundaries. Both paths use the same index format and cursor convention. The writer determines block boundaries, which can differ with workspace size. Changing the read budget preserves saved boundaries. Loading a text-only legacy index builds new posting blocks from its stored text.

## Differences

- The index is unavailable on WASM, which has no temporary files. The crate still compiles for it.

## Tests

[index_cjk.rs](../crates/exreader-reflow/tests/index_cjk.rs) checks both search behaviors, disk-backed reads, legacy postings, result limits and cancellation. [linear_search_words.rs](../crates/exreader-reflow/tests/linear_search_words.rs) checks publication word boundaries.

[index_postings.rs](../crates/exreader-reflow/tests/index_postings.rs) compares all flags and several budgets with a plain scan of the text, on random text with accents, marks, CJK, kana and symbols. It checks saved files byte by byte against a second encoder written from the C header, at four block sizes. It also covers damaged files, legacy files, cancellation and lazy indexing. These tests do not load the C library, so they do not replace an exchange of files between both engines.

```powershell
cargo test --manifest-path rust/Cargo.toml --locked -p exreader-reflow --test index_postings --test index_cjk --test linear_search_words --test publication_index_and_content
cargo test --release --manifest-path rust/Cargo.toml --locked -p exreader-reflow --test index_postings -- --ignored --nocapture
```

The second command reports timings for a synthetic 5 MB book. On one Windows 11 machine, building took 414 ms, saving 312 ms and loading 466 ms. The file has 97 MB, about 19 times the text. The unindexed search ran on text already cached in memory.

| Query | Hits | Indexed | Unindexed |
| --- | ---: | ---: | ---: |
| Rare word | 1 | 0.09 ms | 9.3 ms |
| Rare word, ignoring diacritics | 1 | 0.10 ms | |
| Two CJK characters | 1 | 2.7 ms | 7.9 ms |
| Absent word | 0 | 4.0 ms | 5.8 ms |
| Infrequent whole word | 27 | 0.75 ms | 9.2 ms |
| Frequent whole word | 1,975 | 12.5 ms | 9.1 ms |
| Letter `e` | 177,986 | 14.1 ms | 8.7 ms |

Tokens that occur in nearly every block gain nothing over a scan of cached text.
