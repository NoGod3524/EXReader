# EXReader production readiness · 2026-12-14

Yinuo Xu · [Machine-readable status](docs/validation/production-readiness.json)

## 1. Executive summary

**Hold general release.** An application can evaluate four local packages and retain its original backend. In the new corpus 351 of 2,000 documents failed to render completely. Requiring fidelity on engineering drawings or exact TXT offsets rules out an unconditional switch. No version bump, package publication, main merge or upstream contact.

## 2. Initial repository baseline

[Audit](PRODUCTION_AUDIT.md). The Windows engine was built from c82d84150d04888b2c7b07f9a26be5c3051587a8. Version 3.42.0 on GitHub is older. The [prior six-mode and 472-file results](tools/hell_corpus/wild/integration/README.md) are historical. No changes to the engine, frozen ABI, prior manifests, image limits or E1 thresholds. No fresh claim for the old 1,000-file suite.

## 3. Completed workstreams and evidence scorecard

Each percentage is a requested weight. The task status file covers A1–G4. No weighted pass score was assigned without approved scoring thresholds. A verified measurement can record failures.

| Dimension | Weight | Evidence | Open issue |
|---|---:|---|---|
| Correctness | 20% | [All native outcomes](docs/validation/panel-summary.json) | CMap failures and incomplete images |
| Reliability | 20% | [Measured cycles](docs/validation/PRODUCTION_RELIABILITY_REPORT.md) | Long session, native lifetime and sanitizer coverage |
| Performance | 15% | [Paired SDK calls](docs/validation/INDEPENDENT_ENGINE_BENCHMARK.md) | Native tail and small matched cohort |
| Developer experience | 15% | [Clean installs](docs/RELEASE_READINESS.md) | Node overhead, registry and cross-platform gaps |
| Cross-platform | 10% | [Desktop and mobile boundaries](docs/validation/MOBILE_SDK_REPORT.md) | No phone, tablet or Apple toolchain |
| Maintainability | 10% | [Windows tests and binary hashes](docs/validation/windows-candidate.json) | Release governance and migration tests need expansion |
| Ecosystem | 10% | [Import evaluation](docs/ECOSYSTEM_ADOPTION_REPORT.md) | No downstream production user |

## 4. Before and after

Existing PDF.js comparison → two additional native references, immutable 2,000-file intake and first results. Existing Node subprocess → optional cancellation and structured errors with a measured timing cost. Center-priority rendering → motion bias within visible tiles and rejection of obsolete viewport errors. Platform bridges → an opt-in Dart import preview. Previously published SDK → local, independently installed candidates retaining the same version. The new document populations cannot measure a performance change against the old population.

## 5. Multi-engine results

[Protocol and raw records](docs/validation/INDEPENDENT_ENGINE_BENCHMARK.md). On 40 documents and 849 pages, PDFium, MuPDF and PDF.js completed all 40. EXReader Native and WASM each completed 31. Across 31 paired documents, warm full-document medians were 316.67 ms native, 176.18 PDFium and 200.67 MuPDF. In Node the medians were 340.08 ms WASM and 914.02 PDF.js, while WASM P95 was higher. Concurrent jobs affected timing. No cross-runtime ranking.

## 6. Independent holdout

The 400 reserved PDFs opened, 354 produced a first page and 335 rendered every page. The engine drew 6,168 of 6,526 pages. The 1,600 diagnostic inputs yielded 1,314 complete documents. Publishers and templates overlap. No holdout-specific fix. Treat exposed individual cases as diagnostics in future work.

## 7. Rendering and text correctness

Of 36,245 expected pages, 34,477 drew and 34,672 returned text, possibly empty. 282,832 replacement characters occurred with the single reference fallback. [Diagnostic review](docs/validation/blind/NATIVE_FIRST.md) includes Poppler controls. Do not equate agreement with correctness. [Lab workflows](docs/validation/PDF_READER_EXPERIENCE.md) cover 2× Chrome rendering, navigation and form editing.

## 8. Native and WASM consistency

Matching raster and normalized text digests on the 31 complete panel entries. The same nine documents were incomplete in both. No all-corpus WASM or browser parity claim.

## 9. Reliability and memory evidence

605/605 registered Windows Release CTests passed in 185.44 s, with no disabled or skipped tests in this configuration. The prior 612 figure is not the denominator for this build. [Lifecycle records](docs/validation/PRODUCTION_RELIABILITY_REPORT.md) include 10,000 opens, 100,000 navigation calls, 10,000 zoom/pan operations, 1,000 Worker lifecycles, 1,000 save/reopen cycles and 1/2/4/8-way isolation. Duration 170.45 seconds. Retain the reported no-font failure. Long-term absence of leaks and a fresh sanitizer run for the combined SHA are NOT VERIFIED.

## 10. SDK release readiness

[Release and install records](docs/RELEASE_READINESS.md). Local stage totals through PDF output were 5.14 s for Python, 5.33 s for Node and about 2.06 s for WASM. Single observations exclude downloads. The SDK ZIP consumer checked page count. No registry install claim. Keep Node process isolation under review. Four operation medians worsened under load.

## 11. Mobile SDK readiness

[JVM evidence](docs/validation/windows-candidate.json). The Java 21.0.13 desktop smoke with -Xcheck:jni passed PDF, audio, metadata and reflow lifetime checks. [Android ARM64 AAR](docs/validation/ANDROID_CANDIDATE.md) packaging was byte-identical across two source paths. PR #298 built the iOS device and simulator libraries and type-checked the Swift bridge. No physical device or power result from this run.

## 12. Flutter integration status

[Private Dart package](bindings/flutter). The Dart VM ran the FFI import example on Windows. No Flutter screen, mobile packaging, background cancellation or PDF view was verified.

## 13. EPUB and CJK

[Import results](docs/validation/EPUB_CJK_BENCHMARK.md). 371/376 had nonempty text, with five retained failures. Shortfall 124 editions. Native ruby, vertical and reflow anchor regression cases passed. Full typography and dynamic position restoration on public Japanese light novels are NOT VERIFIED.

## 14. Downstream integration

[Seven candidates and an unsent proposal](docs/ECOSYSTEM_ADOPTION_REPORT.md). Retain the original decoder. A normalized trailing newline could change an annotation offset. The guarded Dart prototype fell back in all six measured inputs and took longer than direct Dart UTF-8.

## 15. ABI compatibility

The Windows DLL exposes 532 names including all 396 frozen names. The remaining 136 were explicitly allowed by the export check. No new public C entry point. ABI symbols alone do not verify every prior consumer.

## 16. Licensing and dependencies

[Notices](THIRD_PARTY_NOTICES.md) and [release inventory](docs/RELEASE_READINESS.md). Native references are isolated test dependencies. No MuPDF code, downloaded PDF or EPUB collection is distributed. Review [PDF intake](docs/validation/blind/README.md) and [book sources](docs/validation/books/README.md) before retrieval. Inventory SBOM hashes are recorded, final platform-specific reconciliation and signing pending.

## 17. Remaining technical debt

Reproduce CMap compatibility on diagnostics, separate decoding from text recovery and maintain strict parsing outside verified conventions. Preserve large-image budgets. Review Node invocation overhead on an idle host. Keep adaptive tile previews and Range telemetry separate from the current visible queue.

## 18. Known limitations

Windows Ninja failed on this checkout's non-ASCII path. An ASCII git archive of the base and the same pinned dependencies built successfully. Redirected showcase output also failed on legacy Windows code pages and was corrected. Fonts, page grid rounding, active host jobs and document templates constrain generalization.

## 19. Unverified claims

NOT VERIFIED for continuous 24-hour reading, complete five-engine coverage, new mobile or Flutter builds, universal font fidelity, independent third-party endorsement, unconditional engine replacement, full six-mode regression and official registry publication. A green PR workflow alone does not verify a strict registered E1 environment on a release SHA.

## 20. Recommended next steps

Resolve dictionary and mapping failures against diagnostic samples. Test a new independent holdout before promotion. Run controlled Node batches, scheduled device lab sessions and the uninterrupted reading mode. Require a final artifact-specific SBOM, signing review and an exact registered E1 replay before considering publication.

## 21. Exact reproduction

Use an ASCII scratch path in PowerShell. Dependencies are pinned by the base checkout. This host used the system trusted root certificates exported to a local PEM for CMake. Never disable verification. The original build populated dependencies in a separate build directory before using FETCHCONTENT_SOURCE_DIR overrides for the ASCII export.

```powershell
$d = 'C:/EXR-check'
$base = 'c82d84150d04888b2c7b07f9a26be5c3051587a8'
New-Item -ItemType Directory "$d/src", "$d/jni/classes", "$d/jni/unicode"
git archive -o "$d/src.tar" $base
tar -xf "$d/src.tar" -C "$d/src"
cmake -S "$d/src" -B "$d/native" -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_BUILD_DX_BINDINGS=ON
cmake --build "$d/native" -j 7
ctest --test-dir "$d/native" -j 3 --output-on-failure --output-junit "$d/tests.xml"
python tools/abi/check_exports.py "$d/native/libexreader.dll" --allow-extra
cmake --install "$d/native" --prefix "$d/jni/stage"
$env:PATH="$d/native;$env:PATH"
gcc -shared -O3 -DNDEBUG -Wall -Wextra -Wpedantic -Werror -Iinclude "-I$env:JAVA_HOME/include" "-I$env:JAVA_HOME/include/win32" bindings/jni/exreader_jni.c "-L$d/native" -lexreader -o "$d/jni/exreader_jni.dll"
javac -encoding UTF-8 -d "$d/jni/classes" bindings/jni/EXReader.java bindings/jni/EXReaderException.java bindings/jni/Smoke.java
java -Xcheck:jni "-Djava.library.path=$d/jni" -cp "$d/jni/classes" org.exreader.Smoke "$d/jni/stage/examples" "$d/jni/unicode"
python -B tools/production_corpus/review.py
python -B tools/check_production_evidence.py
```

Follow each linked workload's commands for dependencies and inputs. Use a fresh output path for each run.

## 22. Commit and CI index

The development branch preserves atomic commits. Review branches contain scoped snapshots based on the audited main. Review separately before integration. [#302](https://github.com/NoGod3524/EXReader/pull/302) compares the combined report against a review-only base containing the five scoped snapshots. CI status is live at each link.

| Area | Development evidence | Review |
|---|---|---|
| Baseline | 2e5f171f8, main c82d84150 | [Historical E1](https://github.com/NoGod3524/EXReader/actions/runs/49212839664) |
| Lifecycle and Render Lab | 9c274eead, cb9b7bd9e, e9e5d8eb8, 750d71440 | [#297](https://github.com/NoGod3524/EXReader/pull/297/checks) |
| Packaging and Node | 284b7ed91, b5c4d75dc, 6c665266d | [#298](https://github.com/NoGod3524/EXReader/pull/298/checks) |
| Dart and EPUB | 2626f9179, a21f532f5, 3f3424b09 | [#299](https://github.com/NoGod3524/EXReader/pull/299/checks) |
| Corpus and panel | b2ed0b2ca, cb9b7bd9e, d947285c0, e5a6a4f6f | [#300](https://github.com/NoGod3524/EXReader/pull/300/checks) |
| Android packaging | 56ba7334d, 943c048d9 | [#301](https://github.com/NoGod3524/EXReader/pull/301/checks) |

The [latest integration E1 run](https://github.com/NoGod3524/EXReader/actions/runs/49225205712) measured 0422e44ca519676decf0cb9136f6025ed6c03370 on AMD EPYC 9V45. All 40 attempts completed with zero warnings and zero breaches. This CPU was unregistered, so advisory=true and accepted=false. Benchmark SHA-256 f501f81ecfab910cda7489ad0b590a8054d85fd0355af8d7b9dd9056bacfbae7. Artifact SHA-256 b8affde80bc59603730a16870422308a459addafa96631bd469016331f39d298. [Apple simulator reports](docs/validation/MOBILE_SDK_REPORT.md) verified 21 checks each on iPhone and iPad simulators in the separate packaging review.

The [combined E1 check at d1fa59950](https://github.com/NoGod3524/EXReader/actions/runs/49224000761/attempts/2) used all eight books after the first attempt stopped at a rate-limited NASA license page. The Xeon 6973P-C result was advisory with zero breaches. The reviewer correctly refused release acceptance. [The Linux sanitizer log for #299](https://github.com/NoGod3524/EXReader/actions/runs/49222662975/job/151427650839) contained 587 passes and one disabled locale test. No release status transfers across commits.
