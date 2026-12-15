# Reflow and reader review

Yinuo Xu · 2026-12-15

The [original register](../manifest.json) and [124 additions](../supplement.json) were fixed at 5d20dd185 before running the reader. The supplemental input uses eight [IDPF reading system samples](https://github.com/IDPF/epub3-samples/releases/tag/20230704) and 116 [public-domain mirror editions](https://github.com/iveezor/litra-books/tree/9db99ddbdd7d2a443eb215fdb8dc218231c2c86d) with distinct SHA-256 and markup-stripped text fingerprints. The 500 editions are a convenience sample. [Feature signals](../features-500.json) include one vertical and one ruby match, 146 table matches and 108 font-face rules. These counts describe markup, not display support.

## Import

### Regression on [e011bab38](https://github.com/NoGod3524/EXReader/commit/e011bab389149f61ee25e690003fd7178a6224bf)

The Windows Release DLL (SHA-256 `517ecc5f84643531de3804df349c0d7b507d25f05082c3f9d3463280557bd9f2`) and Dart 3.14.3 [imported all 500 editions](dart-recovery.jsonl) plus the two local fixtures. The original 494 successes retained the same chapter, character and replacement counts. Two replacement characters remain in classics-0068. All six recovered books returned text without U+FFFD. Eleven EPUB and XML tests passed, including malformed input and traversal checks.

The package and chapter parsers recognize the UTF8 spelling. Manifest paths with an encoded line feed require an exact in-archive match. The strict path validator still rejects them. Full DOM imports retain their resource limits. Only the Dart preview retries an EPUB limit error with EXR_EPUB_TEXT, which keeps chapter text and metadata and omits styling, media and source anchors. The three oversized books still require a chapter reader for rich layout.

For world-0208, buddhist-0366 and idpf-0381, [all 847 linear chapters](text-recovery.jsonl) matched an independent XML traversal after removing whitespace (16,379,079 non-whitespace characters). Reproduce with `python -B tools/production_corpus/check_epub_preview.py DLL EPUB_DIRECTORY`.

### First run

The [Dart log](dart.jsonl) includes every file. [Replay](summary.json) found 494 nonempty imports, including 123 of the additions. Two U+FFFD occurred in classics-0068. Median successful call time including isolate transfer after reading the file was 15.38 ms. Cumulative process peak RSS reached 396,570,624 bytes. The earlier 376-book run used a different build.

Three XML trees hit EXR_LIMIT (world-0208, buddhist-0366, idpf-0381). The two invalid manifest resources in buddhist-0231 and buddhist-0360 each contain an encoded line feed in a filename. The strict URI parser rejects control characters. The package in buddhist-0345 also failed independent XML parsing. No parser limits or path rules were relaxed. Keep the host fallback for these cases.

## Japanese position restoration

The [vertical probe](vertical.json) paginated all 16 parts of Kusamakura in 465 pages. No wrong-mode pages were observed. It excluded 13,700 ruby glyphs from punctuation handling. Zero observed line-head candidates gives no estimate of line-head error rate. Neither glyph shapes nor ruby placement have independent visual ground truth here.

The [position probe](../../../../tools/production_books/restore.c) uses the first visible Han glyph after the byte midpoint of each chapter of at least 512 bytes with an eligible glyph. It verifies exact search from that midpoint, captures an anchor, drops and reloads the chapter, resolves the anchor and locates the corresponding rendered glyph. Two parts supplied no test point. Adjusting [layout defaults alone](defaults.jsonl) moved none of the 14 points. With [explicit user styles](restore.jsonl) changing size from 24 to 36 px and line height from 1.3 to 1.8, all 14 retained their source range on a different page. Use the reader override for this book. One book cannot demonstrate general vertical support.

## Reader and replay

The separate full Ninja Release rebuild from the same native source passed 605/605 CTests in 197.80 s with three lanes, including the vertical boundary, ruby and image tests. Its DLL SHA-256 was 7b20935af6d0e03e3bbc1ba948f36aaa2a68f473267b7413b463cbf91d463b8d. The book run used the earlier DLL identified below.

[Five Chrome contexts](reader.json) on one loopback Atlas PDF gave 578.5 ms median to the first ready canvas plus two animation frames and 178.2 ms to the next page. Both scheduling checks and the showcase tests passed, with no external requests, private writes or showcase errors. See [reader setup](../../PDF_READER_EXPERIENCE.md). Browser and CPU details are in the log. Other work ran concurrently.

Windows x64, GCC 16.2.0 Release, native DLL 195c8fb3eee108fec74866fba2008f32edb7ca17b114f07ac24f7de4365b216d from a5bba1dfc. Dart 3.14.3 and ffi 2.2.0 as in the [original instructions](../../EPUB_CJK_BENCHMARK.md). Run collect.py and supplement.py with the same work directory, then features.py WORK/epub --all. Use both manifests in order with the Dart example. For Windows command length, run the absolute import.dart path from WORK/epub with the absolute DLL and fixture paths, followed by bare filenames. Keep all books local.

Build tools/probes/cjk_measure.c and tools/production_books/restore.c separately with gcc -std=c11 -O2 -Iinclude and the DLL, placing executables next to it. Pass idpf-0377.epub and Windows msgothic.ttc (SHA-256 4bde3e6392b96910fb59094c6c1a4dbfae18fee78d0bf13dc30616837c4f95db). Append 1 for the vertical probe, and run restore both with and without --defaults. Run python -B tools/production_books/review.py to check the stored evidence.
