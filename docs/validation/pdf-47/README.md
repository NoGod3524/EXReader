# PDF compatibility follow-up for the 47 incomplete documents

Yinuo Xu · 2026-12-14

The [previous run](../pdf-351/final.jsonl) completed 1,953 of 2,000 PDFs. Development used the 34 remaining diagnostic cases. The other 13 cases stayed in the holdout split. The same holdout has been measured before, so this is a regression check on a fixed corpus.

## Changes under review

DeepSeek Harness proposed propagating the mask grid to the parent cache and using a bounded grid for skewed scans. The integrated change limits the child path to depth-two stencils and applies the new sampling only to oversized previews. It uses the lengths of the two transformed axes and preserves the original matrix for oblique placements. Source and tile limits remain unchanged. A two-tone CCITT mask tests both polarities, painted output, cache hits and resizing. The real engineering files use JBIG2 masks over JPX images.

The simple-font parser accepts a complete 128-entry seven-bit block and recognizes an extra padded space pair under a full two-byte codespace. Variable-width parsing retains its existing rules. Eight-bit image streams may contain one LF after the complete raster. Truncated samples, extra non-delimiters and multiple trailing newlines remain errors.

The read-only renderer handles physically empty Form streams with a redundant Flate filter. It recognizes a point-sized appearance containing no operations or only a graphics state save and restore. A nonisolated ICC RGB form can inherit an RGB parent after profile validation. This uses the renderer’s existing display RGB representation. Other blending-space changes still require isolation.

## Reproduction

Use the [previous build and environment instructions](../pdf-351/README.md) at engine commit 2e64c66d6. Run from the repository root with a fresh output path. The first command requires the verified corpus, fonts and native build.

~~~sh
python -B tools/production_corpus/native_first.py WORK NEW.jsonl 2e64c66d6a89e1891773baf785e220743d772cc3 --all-pages
python -B tools/production_corpus/compare_all_pages.py docs/validation/pdf-47/final.jsonl --baseline docs/validation/pdf-351/final.jsonl
~~~

Native at 640 px, three lanes and a 30-second timeout per document. Part of the run overlapped local tests. Timings cannot establish performance. A complete draw count does not measure visual fidelity or Unicode accuracy.

## Acceptance

[Full run](final.jsonl) · [Comparison against the previous engine](comparison.json)

| Split | Previously incomplete | Recovered | Still incomplete |
| --- | ---: | ---: | ---: |
| Diagnostic | 34 | 13 | 21 |
| Holdout | 13 | 3 | 10 |
| Total | 47 | 16 | 31 |

1,969 of 2,000 documents rendered completely. All 1,953 previously complete documents retained identical pixel and text hashes. Successful draws increased by 60 to 36,158 of 36,245. Successful text calls increased by 13 to 36,208. U+FFFD remained at 300,327. No individual document lost successful draws or text calls. All 605 local CTests passed and all 396 frozen exports were present.

The remaining 31 files account for 87 missing draws. The leading first errors were decoded-stream cache exhaustion (5) and image dimension or source limits (4). Other first errors include font mapping, group blending spaces, stream filters and work limits. The comparison file lists the full distribution.
