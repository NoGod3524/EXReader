# Mobile SDK status

See the [updated SDK and Flutter review](FLUTTER_READER.md) for the a5bba1dfc downloads, Flutter host checks and remaining device gaps.

Yinuo Xu · 2026-12-14

| Target | Current integration point | Current run |
|---|---|---|
| Android ARM64 | bindings/jni/exreader_jni.c, examples/android Java host and Gradle project | [AAR built and inspected](ANDROID_CANDIDATE.md). Device execution NOT VERIFIED |
| iOS, iPadOS and Simulator | bindings/swift/EXReader.swift and examples/apple | [PR #298 CI](https://github.com/NoGod3524/EXReader/actions/runs/49222651747/job/151427615758) completed both arm64 library builds, Swift type checking and 21 checks each on iPhone and iPad simulators. XCFramework and physical device execution NOT VERIFIED |
| Flutter native | [Dart FFI](../../bindings/flutter/lib/exreader_local.dart), opt-in local library | Desktop Windows x64 Dart analysis and example only. Flutter UI and native bundling NOT VERIFIED |

The Dart package is private. Book.open copies the bytes, holds their allocation through document disposal, and returns copied title and text. Use try/finally for close(). Closing twice and accessing a closed book are checked. preview() owns a document inside an isolate, without sharing native addresses. Use only for bounded inputs. The isolate copies the full text. No cancellable pagination, PDF image view, in-flight cancellation, native memory warning callback, mobile distribution or progress database has been validated in Dart.

[Reproduction and measurements](EPUB_CJK_BENCHMARK.md). Do not infer mobile performance from desktop RSS. PDFKit, Android PDFium, EPUB WebView, frame pacing, CPU, thermal and battery measurements require physical devices. Keep the existing host implementations until lifecycle, backgrounding, cancellation and memory pressure tests pass on each device.

## Apple artifact verification

The macos-15 job used PR head a88efe6b4da23a5405e8cdb6b763f80e1dccde1d. Both host reports identify checkout 640d2b86c23e2a8aeb4eec9aab13456db6df52c9 and SDK 3.42.0. The [host archive](https://github.com/NoGod3524/EXReader/actions/runs/49222651747/artifacts/16722591761) includes two report.json files, device descriptions for iOS 26.2 simulated devices, and an unsigned IPA. Each report records passed=true for 21 checks, including EPUB pixels, text, library deduplication and page navigation. See the apple-mobile job in .github/workflows/native.yml for the device and simulator build and test commands. It targets ARM64 iOS 14 or later. Exact compiler and hardware metadata are NOT VERIFIED.

| Verified bytes | SHA-256 |
|---|---|
| Host archive | 466ebf81984e582c0e62438c239568d20f438041a50ad6f29e244aa4277ffbe9 |
| [Apple SDK archive](https://github.com/NoGod3524/EXReader/actions/runs/49222651747/artifacts/16721694132) | fe51bf41d7556265f7c2bc24e8f33fa375fe24e0aca46a72424e803106cd0dd9 |
| iphoneos/lib/libexreader.dylib | 12017a14d335e00fd718f744aa0a2ca2cd442a37669fe2505225f7c94810309d |
| iphonesimulator/lib/libexreader.dylib | a633ecde8439d88a5d2ddf038fac54a955c463e20f1773b9ea68c252897c77ce |
