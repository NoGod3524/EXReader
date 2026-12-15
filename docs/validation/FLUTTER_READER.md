# Candidate reader integration

Yinuo Xu · 2026-12-15

[Native workflow](https://github.com/NoGod3524/EXReader/actions/runs/49458650701) on a5bba1dfc supplied all three SDK archives. Each downloaded ZIP matched the Actions digest. Later changes to tests and web compilation do not modify the native engine.

| Target | Tested result | Artifact SHA-256 |
| --- | --- | --- |
| [Windows x64](https://github.com/NoGod3524/EXReader/actions/runs/49458650701/artifacts/16841388211) | MSVC exreader.dll exercised through Dart and Flutter | 52d1ab83a3d19513a56b64fcb5bb4bef59588d8cfd321a21493b6923136ef4f2 |
| [Android ARM64](https://github.com/NoGod3524/EXReader/actions/runs/49458650701/artifacts/16842217048) | JNI and Java packaged for API 24+ with tools/abi/package_android.py | b00a5d682ed8da95735a41e86cc55d3396448c787ca6409c6e2cf3c51fd4e637 |
| [iOS and iPadOS](https://github.com/NoGod3524/EXReader/actions/runs/49458650701/artifacts/16841959144) | Native reference host reports from both simulators each passed 21 checks | bd94d15c4b61b5bd3035a590e2dff35bd2d463809f73590f4f65f88aec2ddd80 |

The [Android procedure](ANDROID_CANDIDATE.md) produced a local 4,851,457-byte AAR, SHA-256 207169aa82411a6bddf0506352a112838c1603de02bce66e1b7c3460a7c1e056. JDK 21 reported obsolete Java 8 source and target options. Physical device runs, mobile Flutter builds, mobile storage permissions, power and thermal behavior remain unverified. The Android SDK was absent locally.

On Windows 11 x64 with Flutter 3.50.3 and Dart 3.14.3, both analyzers passed. From bindings/flutter run dart run example/pdf_check.dart DLL. It opened pages 1, 2, 1, verifying 640×440 RGBA with text lengths 181, 131, 181, rejected invalid input and rejected a page past the end. Both the local MinGW DLL and the downloaded Windows binary (f501e5ed32245a0e9b132ba520dc507f39c0e404ac4922b7cc98398a7ab96c57) passed. Both [Flutter widget tests](../../examples/flutter_reader/README.md) passed against the downloaded DLL, covering cancellation, TXT search and font size, EPUB opening, PDF navigation, zoom and restoration. The generated Windows plugin host stopped at Flutter's symlink prerequisite. No developer settings were changed. Native pickers, disk-backed preferences and an installed application remain unverified.

## Downstream decision

The [Wenku8 importer](https://github.com/mikufoxxx/Wenku8_Flutter/blob/ebcd7f1891b54a92fc045c372974d70ec829f10a/lib/local_book_importer.dart) remains at the inspected revision on master, GPL-2.0. The [isolated proxy](../../bindings/flutter/example/import.dart) preserves the original decoder when normalized text differs. All six [repeat trials](books/run-500/dart.jsonl) fell back. The first adapter call took 752.563 ms under concurrent load, subsequent calls 8.036–33.220 ms, direct UTF-8 0.516–9.431 ms. The existing decoder remains preferable. No upstream integration, communication or adoption is claimed.
