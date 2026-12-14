# Native first-page census

[Original JSONL](native-first.jsonl) · [Frozen input manifest](manifest.json) · [Acquisition policy](README.md)

On 14 December 2026 UTC the first whole-cohort run returned a bitmap for **1,738 of 2,000 first pages (86.9%)**. This is an internal compatibility screen. Full-document rendering, visual agreement, extracted text correctness, memory and latency distributions across all 2,000 remain **NOT VERIFIED**. The independent-engine panel uses a subset of these same files. Do not add the panel to this denominator.

## Scope and evidence

The manifest froze at commit b2ed0b2ca before engine testing. Its 2,000 SHA-256 values are unique, totaling 2,105,985,367 bytes and 36,245 pages counted with Poppler pdfinfo. The acquisition log excludes 131 surplus rows, 52 outside the category rule, 70 fetch failures, 16 HTTP 404 responses, four over the 12 MiB cap and two timeouts. No repeated hashes or stream fingerprints were detected within the selected sample. Semantic independence remains uncertain, especially across recurring releases. Chapters are individual PDFs. The holdout split tests new documents with possible template overlap. The native census and five-engine panel overlapped in time with unchanged engine code. No tuning or retries intervened.

| Stratum | Files | Available pages | Opened | First page rendered | Failed |
|---|---:|---:|---:|---:|---:|
| Diagnostic | 1,600 | 29,719 | 1,599 | 1,384 | 216 |
| Holdout | 400 | 6,526 | 400 | 354 | 46 |
| Combined | 2,000 | 36,245 | 1,999 | 1,738 | 262 |

All 1,999 returned page counts matched pdfinfo. There were no worker exits or timeouts during the run. The holdout first-page completion rate was 88.5%. Leave its errors out of targeted development.

| Category | Inputs | Opened | First page rendered | Missing first page |
|---|---:|---:|---:|---:|
| Scientific | 300 | 299 | 294 | 6 |
| Financial | 250 | 250 | 250 | 0 |
| Government | 250 | 250 | 250 | 0 |
| Archives | 250 | 250 | 250 | 0 |
| Office | 200 | 200 | 200 | 0 |
| Japanese | 200 | 200 | 165 | 35 |
| Engineering | 150 | 150 | 28 | 122 |
| Textbook sections | 150 | 150 | 51 | 99 |
| Forms | 100 | 100 | 100 | 0 |
| Large | 150 | 150 | 150 | 0 |

The engineering and textbook rows account for 221 of the 262 missing first pages. The six complete categories include regularly repeated templates, so this mix cannot estimate a universal PDF success rate. None of the returned RGBA buffers were entirely 255. Text extraction ran only after successful rendering. All 1,738 calls returned, including 10 empty strings and 23 nonempty pages with a total of 1,372 U+FFFD characters. Of those replacements, 461 occurred on six holdout pages. No OCR or human transcription checks ran.

## Failure census

These are observed error messages grouped by the first failing operation. Individual messages do not establish whether a document violates the specification.

| Failure family | Diagnostic | Holdout |
|---|---:|---:|
| Open, invalid object stream index | 1 | 0 |
| Render, dictionary key is not a name | 80 | 18 |
| Render, missing, overlapping or ambiguous ToUnicode codespaces or mappings | 64 | 15 |
| Render, oversized image needs 8-bit gray or RGB | 36 | 4 |
| Render, oversized image needs a single FlateDecode filter | 21 | 4 |
| Render, image exceeds display or source limits | 4 | 0 |
| Render, function array exceeds work limit | 5 | 2 |
| Render, unsupported or invalid function | 0 | 1 |
| Render, unsupported or invalid color space | 2 | 0 |
| Render, unsupported stream filter or parameter shape | 0 | 2 |
| Render, invalid Flate stream | 1 | 0 |
| Render, degenerate appearance bounding box | 2 | 0 |

## Reproduction

Run from the repository root on Windows using a fresh external directory. The engine source is c82d84150d04888b2c7b07f9a26be5c3051587a8 and the harness snapshot is d9769a9b53b6e0a6247d8b5d248b36b36dab0400. The engine sources are unchanged between these two revisions. The original JSONL header records the host, Python, GCC, CMake, DLL, scripts, input manifest and fallback font hashes. Imported benchmark helpers used NumPy 2.5.2 and Pillow 12.3.0. The library is the default Release build with AVIF enabled. The platform and compiler influence binary reproducibility. Check the hashes before attributing results to this build.

~~~powershell
$work = Join-Path $env:TEMP 'exr-first-replay'
node tools/production_corpus/freeze.mjs "$work/corpus" replay
cmake -S . -B "$work/native" -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build "$work/native" --target exreader
Expand-Archive -LiteralPath showcase/pdfjs.zip -DestinationPath "$work/node/build/pdfjs"
python -B tools/production_corpus/native_first.py $work "$work/replay.jsonl" c82d84150d04888b2c7b07f9a26be5c3051587a8
python -B tools/production_corpus/summarize_first.py "$work/replay.jsonl"
~~~

Pass the actual engine source revision if rebuilding different code. Each of three sequential reader processes handles one third of the manifest in round-robin order with the standard Liberation Sans fallback. Each request verifies bytes, opens from memory, counts pages, renders the first at 640 pixels wide, hashes RGBA and UTF-8 and closes the document. A failure ends that request. The 30-second response timeout applies per request. Elapsed wall times include IPC, disk, digest and text work, and initial worker startup on first use. Other processes were active. Use this log for coverage only.

The committed log has SHA-256 6c514a694127af64b5a32a80d5f7c225150d4cedf5779b2b13eabaf9e27bcc7b. Running the summary command without an argument validates its IDs, cohort, split and completion markers and prints all counts.

## Four diagnostic examples

[Structured observations and tool hashes](maps.json) cover only two diagnostic documents per error family. The original input bytes and engine were unchanged. The following explanations relate document structure to checks in c82d84150, without claiming that every matching error has the same cause. No holdout example entered this analysis.

| ID | First-page font evidence from pypdf | Poppler pdftoppm output |
|---|---|---|
| mit-0001 | 4 of 5 ToUnicode streams contain three inner def operators, including object 387 | 640 × 829, missing Symbol and ArialUnicode display font warnings |
| mit-0003 | All 9 streams, objects 822 through 830, have the same inner operators | 640 × 828 |
| fdot-0001 | Objects 39 and 40 both declare one-byte 00–FF and two-byte 0100–FFFF | 640 × 415 |
| fdot-0002 | Object 363 declares those same two ranges | 640 × 415 |

For the textbook files, the CIDSystemInfo dictionary includes a bare def token after individual Registry, Ordering and Supplement values inside the dictionary. The [font reader](../../../src/pdf_font.c#L776) delegates the stream to the [CMap reader](../../../src/pdf_cmap.c#L154), which uses [syntax_ops](../../../src/pdf_objects.c#L1994). The [dictionary parser](../../../src/pdf_objects.c#L177) requires another slash-prefixed key or the closing delimiter at that point. The bare token accounts for the dictionary-key message even though both page trees opened. A future compatibility study should isolate this CMap convention from PDF dictionary handling elsewhere.

For the engineering files, one-byte 00–FF overlaps every possible first byte of two-byte 0100–FFFF. [The prefix check](../../../src/pdf_cmap.c#L175) shifts the latter range right by eight bits to compare 01–FF against 00–FF, then reports [ambiguous codespaces](../../../src/pdf_cmap.c#L210). A future study should distinguish fixed-width glyph selection from recovery of Unicode text. Generating a bitmap alone cannot establish which mappings are correct.

To reproduce with pypdf 6.16.1 and Poppler 26.11.0 available on PATH, run the following after the input replay above. The script reads first-page font resources and hashes the original decoded mappings, then stores the first-page PPM digest, dimensions and warnings. Compiler details for the prebuilt third-party Poppler utility are **NOT VERIFIED**.

~~~powershell
python -B tools/production_corpus/diagnostic_maps.py "$work/corpus" "$work/maps.json"
~~~
