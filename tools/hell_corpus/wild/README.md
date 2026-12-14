# Public PDF studies

The [integrated validation report](integration/README.md) compares the same reader build on **all 13,550 pages of 1,000 public PDFs** and the separate 472-file suite. It includes [browser coverage and timings](integration/README.md#full-browser-runs), [rendering controls](integration/README.md#paint-controls) and [Unicode, form and signature checks](integration/README.md#text-forms-and-signatures). Run `python -B tools/hell_corpus/integration_report.py --check` from the repository root to verify the recorded data offline. The studies below document the individual changes and earlier builds.

The [visual follow-up](full/visual.md) covers both cohorts of archived scans,
all 14 standard faces in the viewer, default colour profiles and transparency groups.

[Initial scorecard](../../../docs/validation/PDFJS_WILD_500.md) · [Per-file results](results.json) · [Original diagnostic groups](summary.json) · [First recheck](recheck.json) · [Final recheck](recheck-500.json) · [All pages of 23 files](full-23.json)

This study measures how the readers handle a mix of published documents outside the [472-file suite](../../../docs/validation/PDFJS_200_BENCHMARK.md). Its five sources get equal weight. A recurring production template can affect a whole group. Use the group breakdown when evaluating an application with a different document mix.

## Rendering performance

The [large image zoom check](zoom.md) covers the second cohort’s 10,240 × 6,400 figure. With both cohorts downloaded, run `node tools/hell_corpus/check_display_tiles.mjs build/wild --large-flate` to verify both papers and compare the shipped module with the recorded native pixel hashes.

Page 15 of [2023.acl-long.92](https://aclanthology.org/2023.acl-long.92.pdf)
draws 37 CMYK image references through text clips in a knockout group. The
[tile regression test](../check_display_tiles.mjs) checks the complete 640-pixel
preview, then compares two tile grids against native RGBA hashes. It covers full
pages at widths of 840, 1,200 and 2,000 pixels and a 1,279 × 1,197 pixel region
at a page width of 6,000. Only cropped tiles can skip offscreen image decoding.
After downloading the first cohort and preparing the benchmark fonts, run
`node tools/hell_corpus/check_display_tiles.mjs build/wild` from the project root.

The [paired performance runs](speed/README.md) cover 33 vector, font and shading controls, eight colour cases and an independent 40-patch CMYK comparison. All original measurements below remain available.

## Browser replay

The [browser measurements](browser/README.md) compare EXReader in the browser, EXReader in a dedicated Worker and PDF.js using its own worker. They include the complete standard corpus and every page of the two frozen public cohorts. The [desktop comparison](browser/node-standard.json) uses Node for the two JavaScript engines. The [native paint study](speed/README.md) measures individual optimizations.

Use the Windows setup below for the release DLL, Node canvas backend and Liberation Sans. Restore both public manifests to the same work directory. The five-round desktop command generates the standard cases and extracts the repository's pinned PDF.js distribution. Install Playwright Core locally and provide a Chrome executable. The runner starts a loopback-only server and closes the temporary browser after each run. The commands below run sequentially.

```powershell
$wild = 'tools/hell_corpus/wild'
$work = 'build/wild'
$env:CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe'
$env:PLAYWRIGHT_BROWSERS_PATH = (Join-Path (Resolve-Path build) 'pw-browsers')
npm.cmd install --prefix build --no-audit --no-fund --no-save playwright-core@1.65.2
node build/node_modules/playwright-core/cli.js install firefox
python -B tools/hell_corpus/wild_fetch.py --work $work --restore "$wild/manifest.json"
python -B tools/hell_corpus/wild_fetch.py --work $work --restore "$wild/holdout/manifest.json"
python -B tools/hell_corpus/run_benchmark.py --work $work --library build/rel/libexreader.dll --rounds 5 --idle-percent 25 --out "$work/node-standard.json"
foreach ($suite in 'standard','public') {
  $rounds = if ($suite -eq 'standard') {5} else {3}
  foreach ($browser in 'chrome','firefox') {
    node tools/hell_corpus/run_browsers.mjs --browser $browser --suite $suite --rounds $rounds --out "$work/$browser-$suite.json"
    if ($LASTEXITCODE) {throw 'Browser benchmark stopped'}
  }
}
python -B tools/hell_corpus/browser_report.py --folder $work --out "$work/browser.md"
python -B tests/check_browser_corpus.py --library build/rel/libexreader.dll
```

Use a new output path for a fresh run. The checkpoint next to each JSON file ends in `.jsonl`. Add `--resume` to an interrupted browser command with unchanged inputs, software and options. For a quick diagnostic, repeat `--only` with case IDs or category names and choose a separate path. The full report rejects filtered runs. Omit `--library` to run offline checks. The offline checks read only the published measurements, manifests and bundled PDF.js package.

For the white-background recheck use the same browser command with `--suite public --only acl-modern/2023.acl-long.609 --rounds 5` and a fresh output path per browser. The capture pass in Chrome excluded PDF.js from timing on this file. Four additional launches used `--rounds 1` to repeat the capture independently.

## Forms, layers and signatures

The [form and signature study](forms/README.md) checks raw snapshots on all 1,000 inputs, compares XFA data with an independent XML traversal on 200 IRS files and tests detached signature integrity on 12 separate signed PDFs. It includes synthetic edits and browser tests.

## Raw Unicode checks

The [text audit](unicode/README.md) stores page-bounded UTF-8 digests, counts and input identities. The original run uses the full-page repair build. The repaired run uses the same input PDFs and fallback font. To repeat the two new configurations after restoring the inputs and unpacking the pinned PDF.js fonts, run the following from the repository root. The second configuration needs local copies of the named fonts.

```powershell
$lib = "build/rel/libexreader.dll"
$wild = "tools/hell_corpus/wild"
$faces = @("--face", "build/wild/node/build/pdfjs/standard_fonts/LiberationSans-Regular.ttf", "0",
           "--face", "C:/Windows/Fonts/simhei.ttf", "0", "--face", "C:/Windows/Fonts/calibril.ttf", "0",
           "--face", "C:/Windows/Fonts/cambria.ttc", "1", "--face", "C:/Windows/Fonts/calibri.ttf", "0")
foreach ($batch in "first","second") {
  $manifest = if ($batch -eq "first") { "$wild/manifest.json" } else { "$wild/holdout/manifest.json" }
  python -B tools/hell_corpus/wild_unicode.py --library $lib --manifest $manifest --check-wasm --out "build/wild/$batch-repaired.json"
  python -B tools/hell_corpus/wild_unicode.py --library $lib --manifest $manifest --check-wasm @faces --out "build/wild/$batch-variants.json"
}
```

## Both cohorts in full

[All-page evidence and source tables](full/README.md) include the first full pass over the second cohort and both repair replays. The [initial run](full/second-initial.json) used revision `97c270e2e`. Each run identifies the exact Native and WASM binaries. The recorded revision identifies the checkout used for the build, including runs with local patches.

With the two verified input sets and Node dependencies described below, repeat the two sweeps and check both against the frozen page plans. Choose unused output names or resume an interrupted sweep with `--resume` and its original binaries.

```powershell
$lib = "build/rel/libexreader.dll"
$wild = "tools/hell_corpus/wild"
python -B tools/hell_corpus/wild_compare.py --library $lib --wild-manifest "$wild/manifest.json" --scope all --jobs 4 --out build/wild/first-verified.json
python -B tools/hell_corpus/wild_compare.py --library $lib --wild-manifest "$wild/holdout/manifest.json" --scope all --jobs 4 --out build/wild/second-verified.json
python -B tools/hell_corpus/wild_complete.py build/wild/first-verified.json build/wild/second-verified.json "$wild/full/second-initial.json" --out build/wild/replay
```

### Integrated replay

The [integrated run](full/replay.json) rechecked 1,000 documents and 13,550 pages after the layer, signature, form and glyph mapping changes. All three readers completed every page and text pass. Native and WASM matched each other, including the normalized text and raster hashes previously recorded in both browsers. The two raw text runs also matched the [Unicode audits](unicode/README.md). The two [original all-page runs](full/README.md) retain their per-file rasters and PDF.js reference digests.

The replay stores the new build identities, summaries and text differences. The verifier rejects changed inputs, rasters, sizes and PDF.js text. It reconstructs both measured outcome digests using the earlier tables. No timing or memory comparisons are made in this run. After running the raw Unicode and all-page commands above and the [form audit](forms/README.md) on one build, reproduce the check with the first command below. The second works offline on the published evidence alone.

```powershell
python -B tools/hell_corpus/wild_replay.py --work build/wild --forms build/wild/irs-forms.json --out build/wild/replay.json
python -B tools/hell_corpus/wild_replay.py --check tools/hell_corpus/wild/full/replay.json
```

## Gradient sampling

See the [latest controlled results](tables.md#gradient-sampling-after-holdout-repairs) and [method](../../../docs/validation/PDFJS_FULL_AND_HOLDOUT.md#gradient-sampling-after-the-holdout-repairs). Both readers kept the same raster hashes for all 33 controls. For the separate 68-page gradient check, first run the benchmark command in [Reproduce the current checks](#reproduce-the-current-checks) to prepare the local font directory. Then run these commands from the repository root.

```powershell
python tests/check_pdf_gradients.py --library build/rel/libexreader.dll
python tools/hell_corpus/wild_scorecard.py --out build/wild/tables.md
```

## After the blind run

The [original blind evidence](holdout/blind-500.json) records the three incomplete documents. The [all-page replay](holdout/full-3.json) measures the repaired engine on all 47 pages of those papers, including 41 pages outside the sample. All three readers rendered and extracted text on every page. Native and WASM produced identical per-file hashes for pixels and normalized text. Mean SSIM against PDF.js reached 0.9951, and mean text similarity reached 99.91%.

- Large, plain Flate images and soft masks can be reduced in bands for small previews. When both transformed axes measure at most 1,024 pixels, sources above 32 Mi pixels and up to 64 Mi pixels pay for every inflated channel against the existing page work limit. The 16,384-pixel side cap and full-resolution extraction limits stay fixed.
- For reflected Type 3 fonts, an axis-aligned negative vertical scale allows reversed vertical box endpoints. The glyph matrix stays unchanged.
- Embedded CIDFontType2 collections with at most 16 faces can select the face named in the PDF. A malformed supplementary character can recover its Unicode value from a unique glyph mapping or a single supported OpenType `ssty` alternate lookup. The synthetic [collection test](../../../tests/test_pdf_content_reads.py) covers both coverage formats, missing faces, duplicate alternates and truncated tables.

The [sample recheck](holdout/recheck-500.json) stores the changed captures and the outcome digest. It requires unchanged PDF.js output, keeps all previously successful EXReader render and text digests and compares both EXReader builds. The replay measures correctness only. After the Windows setup and input restoration below, use a new comparison stem.

```powershell
$lib = 'build/rel/libexreader.dll'
$blind = 'tools/hell_corpus/wild/holdout/manifest.json'
python tools/hell_corpus/wild_repair.py --library $lib --out build/wild/full-3.json
python tools/hell_corpus/wild_compare.py --library $lib --wild-manifest $blind --scope sample --jobs 4 --out build/wild/rechecked-sample.json
python tools/hell_corpus/wild_repair.py --compact build/wild/rechecked-sample.json --full build/wild/full-3.json --out build/wild/recheck-500.json
```

## Full documents and the independent holdout

The [full comparison and second blind study](../../../docs/validation/PDFJS_FULL_AND_HOLDOUT.md) cover the build before the holdout repairs. Keep the two cohorts separate. The first 500 PDFs informed repairs. The next 500 were reserved after the feature work and tested without further engine changes during the blind run.

| Run | Inputs | Evidence |
|:---|:---|:---|
| Text audit | All 6,729 pages of the first 500 | [Before](text-before.json) · [After](text-audit.json) |
| Failed text pages | 25 pages in 19 files, all three readers | [Before](text-pages-before.json) · [After](text-pages-after.json) |
| First full comparison | 6,729 pages, then every page in the 16 incomplete files | [First pass](all-6729.json) · [409-page replay](fixed-16.json) |
| Gradient optimization | 33 controlled inputs, five timed trials per engine | [Before](perf-before.json) · [After](perf-after.json) |
| Font substitution and partial recovery | 12 Standard 14 Latin faces and two truncated streams | [Host fonts](host-fonts.json) · [Damaged streams](recovery.json) |
| Final build | All pages of the original 500 and 909 targets from 500 other files | [Full](final-6729.json) · [Blind](holdout/blind-500.json) |

The [holdout selector](../wild_holdout.py) starts from the original ranked URL lists with the first 500 URLs removed. It excludes matching content hashes from both prior cohorts and newly selected files. Three modern ACL papers exceeded the 8 MiB input limit. The [remaining candidates](holdout/candidates.json) and [frozen plan](holdout/manifest.json) record these exclusions before any captures. Reuse this plan to reproduce the study. Running the selector again requires an empty destination and could encounter different bytes online.

### Reproduce the current checks

Use the [Windows setup](#measure-again-on-windows) through the npm install step. Run these commands sequentially from the repository root. Each comparison writes a separate checkpoint directory under `build/wild`. For interrupted comparisons use `--resume` with the original settings. Use a different output stem for a new measurement.

```powershell
$lib = 'build/rel/libexreader.dll'
$first = 'tools/hell_corpus/wild/manifest.json'
$blind = 'tools/hell_corpus/wild/holdout/manifest.json'
python tools/hell_corpus/wild_fetch.py --restore $first
python tools/hell_corpus/wild_fetch.py --restore $blind
python tools/hell_corpus/wild_compare.py --library $lib --wild-manifest $first --scope all --jobs 4 --out build/wild/repeat-full.json
python tools/hell_corpus/wild_text.py --library $lib --out build/wild/repeat-text.json
python tools/hell_corpus/wild_compare.py --library $lib --wild-manifest $blind --scope sample --jobs 3 --out build/wild/repeat-blind.json
python tools/hell_corpus/run_benchmark.py --work build/wild --library $lib --rounds 5 --idle-percent 25 --only vectors-shadings --only real-samples/shading-mesh6 --only real-samples/shading-mesh7 --only real-samples/shading-mesh7-cmyk --only real-samples/shading-function-inks --only fonts-multilingual/base14-times-bolditalic --out build/wild/repeat-controls.json
python tools/hell_corpus/wild_fonts.py --library $lib --out build/wild/repeat-fonts.json
python tools/hell_corpus/run_benchmark.py --work build/wild --library $lib --rounds 1 --idle-percent 100 --only recovery-damaged/flate-tail-2 --only recovery-damaged/flate-tail-6 --out build/wild/repeat-recovery.json
python tests/check_wild_corpus.py
```

The final checks compare successful calls, complete file hashes and paired visual and text metrics. PDF.js 6.5.438 runs locally in Node. Extraction success alone says nothing about character accuracy. The full-document and holdout runs have no timed trials. The timings below the initial scorecard and in the optimization controls apply to their own binaries only.

## Final compatibility recheck

**Native and WASM completed all 906 sampled pages in 500 PDFs.** The [second recheck](recheck-500.json) recovered the remaining 20 ACL papers and three IRS forms. All 477 previously complete raster sets and 498 successful text extractions kept their hashes. PDF.js 6.5.438 produced the same reference output. Native and WASM agreed on the pixel and normalized text hashes of every file. Neither build produced a white target, timed out or exited abnormally.

| Measure | First recheck | Final recheck |
|:---|---:|---:|
| Files with every sampled page rendered | 477/500 | 500/500 |
| Sampled pages rendered | 882/906 | 906/906 |
| Complete text extraction | 498/500 | 500/500 |
| Exact normalized text vs PDF.js | 168/498 | 169/500 |
| Mean text similarity | 99.07% | 99.08% |
| Mean SSIM vs PDF.js | 0.9890 on 477 | 0.9893 on 500 |

The 23 recovered files averaged 0.9953 SSIM on their 46 sampled pages. Across all 500 files mean RGB absolute error was 1.93 on a 0–255 scale. The complete extraction count records successful calls. Text order, spacing and individual glyphs can still differ from PDF.js. For this first cohort, only the initial run was blind. These follow-ups use the same inputs after diagnosis and have no timed trials.

**All 342 pages of the 23 recovered files also passed a separate [full-document check](full-23.json).** This includes the 46 sampled pages and 296 additional pages. All three engines rendered and extracted text on every page with no blank captures. Native and WASM matched one another on every raster and text digest. Relative to PDF.js the mean per-file SSIM was 0.9954, RGB absolute error averaged 1.09, and mean normalized text similarity was 99.82%. Three of the 23 complete text strings matched exactly. The other 477 files retain their original sampling plan.

### What changed

- A non-isolated transparency group may repeat its parent's device color space. A conflicting declaration still fails. The [blend test](../../../tests/test_blend.c) compares explicit RGB with inherited RGB pixel for pixel.
- Office drawings can use tiny transforms and large integer path coordinates. The painter rescales the pen's linear transform and inversely adjusts line width, dash lengths and phase by powers of two. Singular matrices and excessive device coordinates still fail. A dash crossing a vertex can finish there if its residual length rounds to zero movement.
- A font's ToUnicode stream may omit `CMapType` when a single codespace matches the font's code width and the mapping is nonempty. An explicit wrong type fails.
- For display, oversized 8-bit gray, RGB or three-component ICC images with plain Flate compression can decode through a bounded history buffer and box filter. Inputs are capped at 16,384 pixels per side and 32 × 1,048,576 pixels overall. The reduced image has a longest side of at most 2,048 pixels, so high zoom can lose detail. Full-resolution extraction limits are unchanged. [Regression cases](../../../tests/test_pdf_content_reads.py) cover a soft mask, partial edge boxes, checksum and length errors, and rejected dimensions.

The [all-page pass](../wild_full.py) selects exactly the failures from the first recheck, including pages outside the original sample. Three such pages exposed further issues. A misplaced sign in a near-zero decimal in `2023.acl-long.713` p. 5 needed a narrowly scoped drawing-operand recovery. Large integers in `2023.acl-long.234` p. 3 needed validation after a shrinking transform. On `2023.acl-long.784` p. 2 the ICC conversion budget charged cached colors again. Sampling still costs work for every pixel, and each actual transform incurs its full cost.

The following commands describe the earlier build. The first command requires every earlier success to remain unchanged. Later text and image repairs deliberately change some hashes. Use the [current checks](#reproduce-the-current-checks) for those builds.

```powershell
python tools/hell_corpus/wild_recheck.py --library build/rel/libexreader.dll --jobs 3 --previous tools/hell_corpus/wild/recheck.json --out build/wild/recheck-500.json
python tools/hell_corpus/wild_full.py --library build/rel/libexreader.dll --out build/wild/full-23.json
python tests/check_wild_corpus.py
```

## Compatibility recheck

**Native and WASM both completed 477/500 files (95.4%), up from 376/500 (75.2%).** All 100 early ACL scans and one Supreme Court opinion gained complete sampled renders. All 376 previously complete raster sets and 398 successful text extractions retained their hashes. PDF.js completed all 500, with unchanged reference output.

| Measure | Initial EXReader | Repaired EXReader |
|:---|---:|---:|
| Opened | 500/500 | 500/500 |
| Sampled pages rendered | 681/906 | 882/906 |
| Complete text extraction | 398/500 | 498/500 |
| Exact normalized text vs PDF.js | 167/398 | 168/498 |
| Mean text similarity | 99.51% | 99.07% |
| Mean SSIM vs PDF.js | 0.9940 on 376 | 0.9890 on 477 |
| Abnormal exits or timeouts | 0 | 0 |

Adding the 101 newly completed files changes the visual comparison set. Those files averaged 0.9705 SSIM. In the 100 scanned papers text similarity averaged 97.33%. The [court opinion](https://www.supremecourt.gov/opinions/20pdf/594us1r53_0pm1.pdf) now renders at 0.9953 SSIM, while its pre-existing text discrepancy remains at 19.40% similarity.

**23 documents had incomplete renders at this stage.** The first diagnostics flagged 11 files for non-isolated transparency groups, six for stroke matrices, four for image size, two for ToUnicode mappings and one for dash precision. Counts overlap. Their original IDs and diagnostics remain in [the issue index](summary.json).

The [recheck](../wild_recheck.py) runs each engine in a fresh process per file on the original bytes and indices. It compares the reference captures with the original run and checks both EXReader builds against every previously successful raster set and text extraction. It also requires Native and WASM to agree on their new captures. The [evidence](recheck.json) stores changed captures once, keyed by ID, with digests for the original run, repaired sources, binaries and all resulting outcomes. Parallel capture has no timed trials. The time and memory tables in the initial scorecard describe the earlier build.

Three narrow compatibility changes address the [diagnostic pairs](#diagnostic-pairs).

- Descriptorless WinAnsi TrueType fonts named TimesNewRoman, Arial and CourierNew can use corresponding Standard-14 widths, including the comma-suffixed Bold, Italic and BoldItalic styles. Explicit width tables still take precedence.
- The lexer recognizes a device-color operator joined to `BT` when the operand count matches. Strings, names and inline images still use the original bytes across stream boundaries.
- A one-bit DeviceGray image with a single FlateDecode filter can carry up to 16 zero bytes after the last scanline. Short images, nonzero trailing data and the existing image size limits retain their checks.

All three repaired variants match their controls for pixels and normalized text. A separate [all-page check](repaired-probes.json) of [P88-1001](https://aclanthology.org/P88-1001.pdf) completed all six pages. Native and WASM agreed exactly. Against PDF.js, mean SSIM was 0.9763 and normalized text similarity was 99.08%. Only pages 1 and 4 enter the sample scores.

After the setup and restore steps below, run these commands to verify a new build. Outputs default to the local work directory.

```powershell
python tools/hell_corpus/wild_recheck.py --library build/rel/libexreader.dll --jobs 3
python tools/hell_corpus/wild_probes.py --library build/rel/libexreader.dll --verify-fixes --out build/wild/repaired-probes.json
python tests/check_wild_corpus.py
```

## What was frozen

[Candidate URLs](candidates.json) came from these public indexes. The [collector](../wild_fetch.py) contains the full index list and URL patterns.

| Group | Sampling frame | URLs | Selected |
|:---|:---|---:|---:|
| `acl-archive` | [ACL proceedings](https://aclanthology.org/volumes/P90-1/) from 1988 through 1995, individual papers | 373 | 100 |
| `acl-modern` | [ACL 2023 long papers](https://aclanthology.org/volumes/2023.acl-long/) | 911 | 100 |
| `boj` | [Bank of Japan monetary policy releases](https://www.boj.or.jp/mopo/mpmdeci/mpr_2020/index.htm) in Japanese from 2013, 2016, 2020 and 2023 | 394 | 100 |
| `court` | [US Supreme Court opinions](https://www.supremecourt.gov/opinions/slipopinion/23), terms 2020 through 2023 | 237 | 100 |
| `irs` | [IRS PDF index](https://www.irs.gov/downloads/irs-pdf), form links on index pages 0–11, excluding the W-9 and 1040 controls | 265 | 100 |

1. Within each source sort unique candidate URLs by SHA-256 of UTF-8 `exreader-wild-v1`, a line feed and the URL. Take the first 100 distinct PDFs up to 8 MiB each with a PDF header in the first 1,024 bytes. Record any exclusions. All five ranked prefixes qualified without replacements. None of the 500 content hashes occurs in the previous 472-file baseline.
2. Count pages independently using pypdf 6.16.1. Sample zero-based index 0 and `floor(page_count / 2)`, once each. If the counter fails, retain page 1 and record an unknown count. All counts were available here. The 94 single-page files and 406 longer files give 906 sampled pages. The study cannot establish full-book completion.
3. Rank the 500 files by applying the same seeded hash to each lowercase content digest. Freeze the ordered [manifest](manifest.json) before the first engine run. Record file URLs, SHA-256, byte lengths, page counts and selected indices. The run uses EXReader source at `8a5b6a8e5` with the benchmark scripts in this checkout. The runner and binary digests in [results.json](results.json) identify the actual measurements.
4. Measure the original bytes with no document-specific adjustments. All three readers use independent fresh processes for each document. The six engine orders rotate. The driver waits for system CPU use at or below 25% over half a second before each triplet. The per-process timeout is 60 seconds. Unhandled abnormal exits and timeouts remain failures. Missing runtimes and ordinary script errors stop the run for diagnosis.

The repository holds URLs, metrics, hashes and diagnostics. The downloaded PDFs stay under the ignored `build/wild/corpus/` directory. Page text and RGBA files exist only during comparison. Upstream URLs can change. Replay rejects changed content, so keep the local cache for future comparisons.

## Interpreting the metrics

- Every input contributes to opening and completion. Opening requires a positive page count. Completion requires the expected count and a bitmap for each selected page on the capture pass. Partial page captures still contribute to the page count column. White pages, diagnostics and text failures are recorded separately.
- Render at 640 px width on white, with Liberation Sans fallback for the two EXReader engines. The bundled PDF.js 6.5.438 uses its local standard fonts, CMaps and codecs, with system fonts disabled. This measures headless Node and canvas without DOM overlays, scripted form behavior, browser GPU rendering or network streaming.
- [Pixel and text measurements](../metrics.py) follow the original suite. Visual comparison requires equal dimensions at every selected page. SSIM uses 8 × 8 BT.601 luma windows and MAE uses RGB on a 0–255 scale. Average pages within a file and give each file one vote. Agreement with PDF.js measures similarity. Either engine can omit content.
- Text comparison normalizes to NFC and collapses whitespace. Page boundaries matter. Similarity is one minus summed code-point edit distance divided by summed longer-page lengths. Exclude jointly empty text from the headline text denominator. Scores include one-sided omissions when both text calls succeeded. A target number in the output is a one-based slot in `indices`, so target 2 in `[0, 5]` is page 6.
- First pass captures bitmaps, peak process RSS before extraction, and text. RSS includes the runtime, input and readback. Three timed trials each reopen the in-memory bytes and render the same targets, including RGBA readback. Timings exclude process startup, file I/O for inputs and outputs, extraction, hashing and teardown. Compare medians of paired open plus render sums. A changed raster on a repeat disqualifies the timing. Paired win counts in the summary use the original symmetric factor of 1.10.
- A document with no complete visual pair cannot contribute to SSIM or timings. For example, a whole source can disappear from the speed comparison. Read coverage first.

## Diagnostic pairs

The [probe script](../wild_probes.py) checks the source structures independently with pypdf and creates six small PDFs from scratch. It changes one condition per pair. None of the six contributes to the 500-file score. [Observed structures and control hashes](probes.json) preserve the checks without embedding any source page.

| Probe | Observation in the public sample | Controlled difference |
|:---|:---|:---|
| `ocr-widths` | All 200 selected archive pages have a CCITT image, an invisible-text operator and a TrueType font resource without `/Widths`. | Keep a painted rectangle and invisible letter A. Omit the explicit character range and width from its TimesNewRoman font. |
| `stream-join` | On 83 of those pages, one content stream ends in `RG` and the next begins with `BT`. | Remove just the space between the two operators in adjacent streams. |
| `image-padding` | In `court/594us1r53_0pm1` page 1, the one-bit gray image is 202 × 160. It needs 4,160 decoded bytes. The stream has 4,176 with 16 trailing zero bytes. | Append 16 zero bytes to the decoded samples of an 8 × 8 one-bit image. |

On the initial build all three engines rendered all three controls. PDF.js produced matching pixels and normalized text within each pair. Native and WASM rejected each variant with the corresponding public-file diagnostic. The first two variants also prevented text extraction. The image variant preserved the text result.

The relevant code reads [simple font metrics](../../../src/pdf_font.c#L368), [joins page content streams](../../../src/pdf_pages.c#L169) and [compares decoded image length with row size times height](../../../src/pdf_image.c#L295). Diagnose these separately from the [image size budget](../../../src/pdf_image.c#L163) and the [non-isolated group rejection test](../../../tests/test_pdf_groupcs.c#L83). In particular, accepting a separator at an operator boundary must preserve content that intentionally spans streams.

## Replay the published evidence offline

From the repository root, the following commands use only Python's standard library. NumPy enables one additional capture test.

```powershell
python tests/check_wild_corpus.py
python tools/hell_corpus/wild_report.py tools/hell_corpus/wild/results.json --out build/wild/scorecard.md --summary build/wild/summary.json
```

The checks reconstruct ranked selections, validate page and timing denominators, verify digest relationships and regenerate the published report. The summary's `issues` maps each distinct diagnostic to affected document IDs per engine. A file can have multiple diagnostics.

## Measure again on Windows

Use the repository's Release toolchain and the checked-in WASM and PDF.js builds. Run the following on an idle host. The restore step downloads missing inputs and verifies cached files. A changed URL or file requires the original bytes, stored as `build/wild/corpus/<sha256>.pdf`.

```powershell
python -m pip install numpy==2.5.2 requests==2.34.2 pypdf==6.16.1
New-Item -ItemType Directory -Force build/rel/tmp,build/wild/node | Out-Null
$env:TEMP = $env:TMP = (Resolve-Path build/rel/tmp).Path
$env:SSL_CERT_FILE = python -m certifi
$env:CURL_CA_BUNDLE = $env:SSL_CERT_FILE
cmake -S . -B build/rel -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_ENABLE_IMAGE_AVIF=OFF
cmake --build build/rel --target exreader --parallel 6
npm.cmd install --prefix build/wild/node --no-audit --no-fund --no-save node-win-x64@26.0.0 @napi-rs/canvas@1.0.13
$sample = 'tools/hell_corpus/wild/manifest.json'
python tools/hell_corpus/wild_fetch.py --restore $sample
python tools/hell_corpus/run_benchmark.py --wild-manifest $sample --library build/rel/libexreader.dll --rounds 3 --timeout 60 --idle-percent 25
python tools/hell_corpus/wild_report.py build/wild/wild-results.json --out build/wild/repeat.md
python tools/hell_corpus/wild_probes.py --library build/rel/libexreader.dll
```

Repeat the benchmark command with `--resume` to continue after an interruption with identical binaries, settings, scripts and inputs. A new run with the same selection mode replaces its checkpoint. The full sample and selected cases have separate checkpoints. To collect a new independent sample from the current indexes, use `python tools/hell_corpus/wild_fetch.py --work build/new-sample --freeze 100` and pass the new manifest explicitly to both runner and report.

### Target one regression

```powershell
python tools/hell_corpus/run_benchmark.py --wild-manifest tools/hell_corpus/wild/manifest.json --library build/rel/libexreader.dll --only acl-archive/P93-1023 --rounds 3 --timeout 60
python tools/hell_corpus/wild_report.py tools/hell_corpus/wild/results.json --check-repeat build/wild/wild-selection-results.json
```

Repeat `--only` with IDs or source groups. The comparison checks inputs, page indices, success flags, normalized text, rasters and agreement metrics for every selected file. It ignores timing and RSS. An intentional rendering change should produce a difference. Inspect the changed IDs before replacing any baseline.
