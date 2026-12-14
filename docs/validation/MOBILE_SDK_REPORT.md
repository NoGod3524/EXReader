# Mobile SDK status

Yinuo Xu · 2026-12-14

| Target | Current integration point | Current run |
|---|---|---|
| Android ARM64 | bindings/jni/exreader_jni.c, examples/android Java host and Gradle project | [AAR built and inspected](ANDROID_CANDIDATE.md). Device execution NOT VERIFIED |
| iOS, iPadOS and Simulator | bindings/swift/EXReader.swift and examples/apple | [PR #298 CI](https://github.com/NoGod3524/EXReader/actions/runs/49222651747/job/151427615758) completed both arm64 library builds and Swift type checking. XCFramework and physical device execution NOT VERIFIED |
| Flutter native | [Dart FFI](../../bindings/flutter/lib/exreader_local.dart), opt-in local library | Desktop Windows x64 Dart analysis and example only. Flutter UI and native bundling NOT VERIFIED |

The Dart package is private. Book.open copies the bytes, holds their allocation through document disposal, and returns copied title and text. Use try/finally for close(). Closing twice and accessing a closed book are checked. preview() owns a document inside an isolate, without sharing native addresses. Use only for bounded inputs. The isolate copies the full text. No cancellable pagination, PDF image view, in-flight cancellation, native memory warning callback, mobile distribution or progress database has been validated in Dart.

[Reproduction and measurements](EPUB_CJK_BENCHMARK.md). Do not infer mobile performance from desktop RSS. PDFKit, Android PDFium, EPUB WebView, frame pacing, CPU, thermal and battery measurements require physical devices. Keep the existing host implementations until lifecycle, backgrounding, cancellation and memory pressure tests pass on each device.
