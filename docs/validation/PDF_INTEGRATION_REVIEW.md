# Integration checks for the PDF recovery branches

Yinuo Xu · 2026-12-14

## Scope

[PR 303](https://github.com/NoGod3524/EXReader/pull/303) is the rendering change above the combined production review in [PR 302](https://github.com/NoGod3524/EXReader/pull/302). [PR 304](https://github.com/NoGod3524/EXReader/pull/304) adds text recovery. Before CI fixes, the two review trees matched 9632d3dc3 and 3fd6792df respectively. The exact candidates after fixes are 86ed6ee93b4d1314cbc920ee06783d449b7ebfb3 and a5bba1dfc78ca0de874f0e011faf7ea813bef385. The development baseline remains c82d84150. This review does not authorize merging or publishing.

The [earlier Dart review](https://github.com/NoGod3524/EXReader/pull/299) had two independent failures. The macOS twenty-slide test recorded a 290.583 ms maximum against 200 ms and a 1.258 ms median. Simulator startup exceeded 180 seconds. The [macOS](https://github.com/NoGod3524/EXReader/actions/runs/49222662975/attempts/2) and [simulator](https://github.com/NoGod3524/EXReader/actions/runs/49222663146/attempts/2) reruns and the dependent core check passed at unchanged dca7a561b. The intermittent behavior needs monitoring.

## Checks on the integrated candidate

- [Linux dependency check](https://github.com/NoGod3524/EXReader/actions/runs/49458650701/job/152249945269) registered 154 objects, 2,035 symbol references and 1,618 header dependencies. No inverse references or inverse includes. All 602 tests passed on this job.
- [Web and sanitizer run](https://github.com/NoGod3524/EXReader/actions/runs/49458656345) passed. The new WASM from Emscripten 4.0.21 measures 2,455,815 bytes, 1,038,340 bytes with Brotli. Both fit the existing limits. The CI module SHA-256 is 7d492e427900ac87a7e1218a88ed0eb71f47dc93216a49d0444e90631f4cb3bc. The Chrome and Firefox feature tests passed in direct and Worker modes.
- The local Windows build measured 2,456,295 bytes and 1,039,035 bytes with Brotli. Its module SHA-256 is d4c0d67544564639def60c1754ffec47800194ac043e8d70ab2788f02f5a85a5. The local and CI binaries differ. All 18 RGBA digests from the nine color controls agreed with the earlier distributed module in both execution modes. The embedded CMYK profile round-trips byte for byte. The first use allocates a temporary 227,488-byte decoding buffer. The repository's prebuilt distribution is a separate artifact.
- Optimizing the full PDF interpreter at -Oz triggered an Asyncify rewind trap in read_section. Compiling pdf_objects.c at -Os preserved range reading. Both streaming suites passed. Additional local probes used chunks of 31, 64, 73, 97, 127, 511, 1023, 4093 and 8192 bytes. The underlying optimizer interaction remains unexplained.
- [E1 initial run](https://github.com/NoGod3524/EXReader/actions/runs/49458686315) ran on an unregistered environment and failed strict review. [Strict replay](https://github.com/NoGod3524/EXReader/actions/runs/49459357119) on the same commit passed the registered checks for 40 processes and eight books with zero warnings.
- [Required native core](https://github.com/NoGod3524/EXReader/actions/runs/49458650701) passed. The iPhone and iPad simulator reports each contain 21 passing checks. A clean Windows x64 Release build at a5bba1dfc passed 605 of 605 CTests in 176.94 seconds and exported all 396 frozen names among 532 total exports. The SHA-256 of libexreader.dll is 195c8fb3eee108fec74866fba2008f32edb7ca17b114f07ac24f7de4365b216d.
- At 23:26 Eastern on 14 December 2026, GitHub reported 18 successful and two skipped checks for PR 303, 34 successful and four skipped for PR 304, 36 successful and four skipped for PR 299. All remain drafts. No skipped job is counted as a pass.

~~~sh
python -B tools/production_stress/review_e1.py a5bba1dfc78ca0de874f0e011faf7ea813bef385 49459357119
python -B tests/check_wild_corpus.py
node tools/production_corpus/check_web_colors.mjs wasm LOCAL_WASM_DIRECTORY CI_WASM_DIRECTORY
~~~
