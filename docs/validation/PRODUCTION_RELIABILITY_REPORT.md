# Production reliability review

2026-12-14 · **PARTIALLY_VERIFIED** · Windows x64, Node 24.19.0, Intel Core Ultra 7 256V.

## Lifecycle checks

The [cycle log](../../tools/production_stress/evidence/cycles-samples.jsonl) starts with the clean input set at `6d8e67ff9c99924a81aa4b179c275bd2427d449e`, hardware, Node binary digest, dependency versions, module and fixture hashes. The [smoke log](../../tools/production_stress/evidence/smoke-samples.jsonl) records the smaller CI workload. Both used the repository's distributed WASM binary `4515c0b2ac630291d2c65ed45c417737151232017b34ec0c29584a85ca48e106`. The build recipe specifies Emscripten 4.0.21 and [pinned libraries](../../cmake/deps.cmake). Exact compiler provenance for that prebuilt binary is **NOT VERIFIED**.

| Scenario | Completed in cycles mode | Assertion |
|---|---:|---|
| Open and close | 10,000 | Two pages on open, zero after close |
| Page turns | 100,000 | Alternating red and blue synthetic pages at 96 px, dimensions and corner colors |
| Zoom and pan | 10,000 | Sixteen repeating 64 px tile requests on Field Notes across scales 1–4, stable RGBA digests |
| Edit and save | 1,000 | Independent Station edits, rejected overlength edits preserve saved bytes, reopen and read back |
| Concurrent documents | 1, 2, 4, 8 | Separate Workers meet at a barrier after distinct edits. Queued cancellation rejects with AbortError. Each Worker keeps its value. |
| Worker lifecycle | 1,000 | Create, open, render, check, close and await termination, separate from barrier cases |

The completed workload took 170.450 seconds. The direct module stayed at 16 MiB of linear memory at all 60 phase samples. Each repetitive phase rejects further linear growth after its first tenth. This measures reserved linear capacity. It cannot detect leaks within the allocation or inspect another Worker's heap. Node reported a peak RSS of 308,032 KiB and final RSS of 106,135,552 bytes. Between Worker 100 and 1,000 RSS rose from 99,577,856 to 106,135,552 bytes. JS heap use rose as well. No forced GC was used. No active MessagePort was observed at phase samples. [Windows polling](../../tools/production_stress/evidence/cycles-process.csv) recorded 194–199 handles across 163 samples, including live Workers. The final poll preceded the last termination. A persistent leak or a stable long-term plateau cannot be inferred from these measurements.

The public form fixture needs a fallback font. An exploratory no-font render failed with a missing-font error and Node printed a libuv close assertion at uncaught exit. The counted runs use the tracked Noto Sans fallback. The uncaught-exit behavior needs separate investigation. During input selection, rendering the mixed-purpose `pdf-pages`, `pdf-page-view`, `pdf-public` and `pdf-public-text` fixtures encountered unsupported operators, an empty crop intersection or an invalid JPX stream. These are diagnostics outside the synthetic page-turn workload. No existing fixture classifications changed.

## Reproduction

Use Node 24 from the repository root. Each Windows capture requires a fresh output directory.

```powershell
node tools/production_stress/lifecycle.mjs smoke
./tools/production_stress/windows.ps1 cycles build/stress-cycles
./tools/production_stress/windows.ps1 reading build/stress-reading
```

On other hosts run `node tools/production_stress/lifecycle.mjs cycles` or `reading` and retain stdout as JSON Lines. Require zero exit and the final finished record. Reading mode alternates the two form pages at 640 px with a one-second pause for 24 hours, logging every 60 turns. **NOT VERIFIED** for a 24-hour session. The [CI smoke job](../../.github/workflows/production-lifecycle.yml) uses the same assertions with smaller counts. Local smoke completed in 4.550 seconds. Remote CI remains a separate requirement.

## Scope of the existing gates

| Area | Existing evidence to rerun | Remaining boundary |
|---|---|---|
| PDF objects, JBIG2, JPX, Flate, images | `tests/test_pdf_objects.c`, `test_pdf_jbig2.c`, `tests/pdf_jpx`, `tests/test_image_formats.c`, large Flate cases in `tests/test_wasm_reader.mjs` | The cycles case does not exercise every codec. The decoded stream budget in `src/pdf_objects.c` uses the 128 MiB input bound. |
| Fonts, shaping, EPUB and ZIP | `tests/test_font.c`, `test_pdf_font.c`, `test_epub_strict.c`, native CTest and reading corpus | PDF form edits do not certify repagination or native text shaping. |
| Cache and ownership | `tests/test_budget.c`, `test_pager.c`, `test_pdf_streaming.c` | Configure positive byte budgets for session and pager caches. Zero can leave only a count limit. Source defaults are 64 KiB chunks and 4 MiB cache. WASM maximum is 512 MiB per instance. |
| Edit persistence, cancellation | `tests/test_docx_edit_alloc.c`, `tests/test_wasm_reader.mjs` and the cycle log | In-memory PDF save and queued abort do not establish disk write atomicity or bound running codec interruption latency. |

Historical [native sanitizer](https://github.com/NoGod3524/EXReader/actions/runs/49210335788/job/151388326403) and [PDF sanitizer](https://github.com/NoGod3524/EXReader/actions/runs/49210335619/job/151388326350) checks passed at `119ac864b5421d5299c8a507e90edbc22da65812`. Fresh ASan and UBSan results on the final candidate are **NOT VERIFIED**. Retain native CTest logs, ABI checks and the separate reliability workflow records in release review. Its CPU-hour accounting does not measure continuous reading time.

## E1 release review

The [CI smoke on #297](https://github.com/NoGod3524/EXReader/actions/runs/49223156953/job/151429216618) passed. The [Linux sanitizer archive on #299](https://github.com/NoGod3524/EXReader/actions/runs/49222662975/artifacts/16722705972) matched SHA-256 bdb7ded1f8b522131911799003958be2918ec9aae0853ccfe72c9d3a9d69500d. The native Debug sanitizer job on Ubuntu 22.04 recorded 587 Test Passed entries, zero Test Failed entries and one disabled native-locale-numbers entry in the CTest logs. No ASan or UBSan report appeared in LastTest.log. PR head dca7a561b368e64ffd7dc57985a217b3eff09d25, unchanged native sources. Exact sanitizer binary hashes and physical runner hardware are NOT VERIFIED.

For the [integration check](https://github.com/NoGod3524/EXReader/actions/runs/49224000761/attempts/2), attempt one collected seven inputs because the NASA license page returned HTTP 429. Attempt two collected all eight. Run `python -B tools/production_stress/review_e1.py d1fa59950488e5247ebf67a368a73313afffb289 49224000761 --attempt 2`. The 40 attempts replayed, but strict acceptance was refused on the unregistered Intel Xeon 6973P-C. Artifact SHA-256 a4b17d7b6198e84edf5262dd2a805f7865038da7b2c37122feae028bec643703, benchmark SHA-256 f501f81ecfab910cda7489ad0b590a8054d85fd0355af8d7b9dd9056bacfbae7. No thresholds or registry entries changed.

The new reviewer consumes the existing gate and untouched frozen registry. From a full checkout with GitHub CLI artifact read access, run the following historical controls with Python 3.14.7 and gh 2.105.0 while Actions artifacts are retained.

```sh
python -B tools/production_stress/review_e1.py c82d84150d04888b2c7b07f9a26be5c3051587a8 49212839664
python -B tools/production_stress/review_e1.py 119ac864b5421d5299c8a507e90edbc22da65812 49210811919
```

The [baseline](../../tools/production_stress/evidence/e1-baseline.json) passed strict replay on Xeon 8573C, 40 processes, eight books and zero warnings. The second command exited 1 with `No strict acceptance for this environment` on the [advisory control](https://github.com/NoGod3524/EXReader/actions/runs/49210811919). The reviewer verifies the workflow SHA, Actions ZIP digest, raw samples, page signatures including pixels, text and positions, memory and latency comparisons, then requires a registered strict result. Review any reported warnings separately. For release substitute the actual candidate SHA, run ID and optional `--attempt`. A different SHA or expired evidence blocks acceptance. **NOT VERIFIED** for the final candidate.
