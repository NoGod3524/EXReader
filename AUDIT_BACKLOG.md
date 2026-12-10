# EXReader performance audit backlog

Yinuo Xu · 10 December 2026

Baseline `3f8ebda6a073f5181c218307aefaffabbaa642b3`, SDK 3.42.0, Windows x64 Release. Ranking weighs the cost at an SDK entry point, how often that path runs, and the cost of preserving its contract. Each score runs from 1 (low) to 5 (high). Impact covers latency, memory or correctness. Risk rates the chance of changing a supported result. Effort includes verification.

| Rank | Opportunity and evidence in the baseline | Impact | Risk | Effort | Decision |
|---:|---|---:|---:|---:|---|
| 1 | Unicode boundaries. A scalar can trigger seven searches in generated property ranges on the path through `exr_text_step` and `exr_line_character`. The same step serves streaming layout. About 1 MiB of ASCII takes 201.55 ms at p50 in the initial capture. | 5 | 2 | 2 | Implemented ASCII tables and BMP block bounds. Exhaustively checked the complete codespace and both conformance corpora. |
| 2 | PDF page content. Both text extraction and painting allocate and fill a second buffer even when `/Contents` is one already decoded stream. The copy can coexist with up to 64 MiB of stream data. | 5 | 3 | 2 | Implemented operation-scoped borrowing. Tested direct and singleton streams, multi-stream token splits, memory pressure, independent readers and the page cap. |
| 3 | EPUB media. Projection searches the entire media directory for each visited element. Export also searches it for each text node. The directory is produced in node order and holds up to 4,096 items. Loading the 4,096-item chapter takes 191.02 ms at p50 in the initial capture. | 4 | 2 | 1 | Implemented binary lookup in both directions using the existing directory and parent links. Tested cap, hidden and fallback behavior through load and export. |
| 4 | Fixed-page selection. Selecting eight regions scans the entire immutable snapshot twice. On a 32,768-region snapshot, 128 selections take 66.98 ms at p50 in the initial capture. PDF extraction emits ranges in content order, while host providers can supply any order. | 4 | 2 | 2 | Implemented candidate windows for monotone endpoints with an arbitrary-order fallback. Verified exact 128 MiB capacity and the next byte after removing the redundant retained-size field. |
| 5 | Reflow image painting in `raster.c`. Each destination pixel goes through four-tap sampling and source-over even at native image dimensions. | 3 | 3 | 3 | Measure a photo-heavy reflow corpus at integral and fractional scales, including translucent pixels and gray destinations, before adding a fast path. |
| 6 | Bidi scratch in `bidi.c`. A nonempty paragraph allocates three index arrays and three byte arrays. On x64 their requested scratch totals 27 bytes per scalar. | 3 | 3 | 2 | Measure mixed-direction paragraphs that reach this code after the layout fast paths. Compare 32-bit indices with a single aligned workspace allocation. |
| 7 | SMIL target lookup in `media_overlay.c` and publication link fallback in `publication.c` scan node or part directories. | 3 | 3 | 3 | Measure long, heavily linked books. An index must retain ambiguous and case-folded match behavior. |
| 8 | Fixed-page pointer hit testing in `fixed_text.c` measures the distance to each quadrilateral. | 3 | 3 | 3 | Compare an inexpensive bounding-box rejection with indexing on annotation-heavy pages. Equal-distance ties, rotated quads and zero-area quads constrain the design. |
| 9 | Page and chapter cache promotion moves a prefix of at most 64 entries. PDF raster scratch uses 16 slots and a 64 MiB cap. | 2 | 3 | 3 | Keep the small bounded arrays. A hash/LRU replacement needs a cache-pressure trace that shows promotion dominates layout, decoding or allocation. |
| 10 | Grayscale fixed-page output in `blend.c` holds RGBA and a one-byte-per-pixel output together during conversion. | 2 | 3 | 2 | Measure large grayscale output and retained allocator size. In-place compaction would also change the partially converted state on cancellation. |

## Design comparisons

| Path | Candidates and trade-offs |
|---|---|
| Unicode | Full-range binary search provides the reference. A lower-bound guard skips tables whose first range starts above the scalar. A 128-entry ASCII lookup removes searches on common Western text. A 256-codepoint block index narrows searches throughout the Basic Multilingual Plane for about 3 KiB across six tables. Compare actual library builds on Latin and mixed-script inputs. |
| PDF | Exact concatenation bounds memory and handles tokens split across streams. Caching concatenated pages would consume a second retained-byte budget and complicate eviction. An operation-scoped view can borrow a single stream and keep exact concatenation for arrays with multiple members. Compare decoded-byte ownership and RSS independently of raster size. |
| EPUB | Filtering lookups by element tag preserves the linear search among media elements. Binary search uses the existing sorted element IDs with zero extra entries and also serves export by looking up a text node's parent. A node-indexed array offers constant-time lookup but costs up to one extra entry for each of 262,144 nodes. |
| Selection | A bounded linear walk can stop once it passes the selection. Binary search can skip the prefix on snapshots with monotone endpoints. A separately sorted interval index could also accelerate arbitrary ranges but would add construction work, retained storage and an ordering step on output. |

The [final report](FINAL_REPORT.md) records the measured choices, regression results and remaining work.
