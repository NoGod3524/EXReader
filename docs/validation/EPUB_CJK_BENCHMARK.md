# EPUB and CJK import check

The [500-edition follow-up](books/run-500/README.md) covers the original inputs and 124 additions. It includes Japanese vertical layout and anchor restoration.

[Inputs, source review and features](books/README.md) · [Raw rows](books/dart-import.jsonl)

A Windows Dart caller imported **371 of 376** distinct public EPUB editions and obtained nonempty text. The target was 500, leaving 124. All five failures remain in the data. XML parsing stopped for world-0208 and buddhist-0366, manifest resources failed for buddhist-0231 and buddhist-0360, and buddhist-0345 lacked a readable spine. The last also failed the independent structural check. Two replacement characters were counted across successful books. No transcription ground truth was used.

The same call opened the repository's float-ruby and float-vertical-rl fixtures. That demonstrates access to text only. The public sample lacks confirmed Japanese vertical novels. Glyph placement, pagination, footnotes, line spacing, position restoration and visual parity are NOT VERIFIED by this check. Use the existing CTest layout cases as separate controls. TXT loses a trailing newline on reflow. An exact-text importer needs a fallback. HTML, DOCX, MOBI, FB2 and RTF have enum entries only in this binding. CBZ and PDF need separate fixed-page handles.

## Reproduction

Native engine c82d84150d04888b2c7b07f9a26be5c3051587a8, GCC 16.2.0 Release, Ninja, CMake 4.4.2, Windows 11 26300 x64, Core Ultra 7 256V. DLL SHA-256 62ea4fccd137f89a1fa07e75f6a1fa5e09fa591011abf36a3d0b0165a4d9bcb7. Dart 3.14.3 executable 0f18bf8625e1948c350fd32561afc988625fc0b8f1be7ebd5847a5baab0b3a04, ffi 2.2.0. Adapter 2626f91799008d053a24be14d67ccdeb4416711b. Manifest a21f532f5e98ef56cf4a791806d606f6553382dc, SHA-256 7777406129ba6e8ebef11c4c3250c39915a5d54ecf60b103b7fa170f3538c755.

The manifest digest above describes the Windows CRLF file used during the run. Git stores the same JSON with LF as e6849ad4cb1f9dff2711529d177688f2bf1179ad61b2f10103ca3ef8ae4fe809. Input digests cover original binary bytes without normalization.

From the repository root on PowerShell with Dart on PATH, set $d to the absolute scratch directory containing native/libexreader.dll. Follow the input register to populate epub. Then run

```powershell
$paths = foreach ($r in (Get-Content docs/validation/books/manifest.json -Raw | ConvertFrom-Json).documents) {
  $p = Join-Path "$d/epub" $r.file
  if ((Get-FileHash -LiteralPath $p).Hash -ne $r.sha256) { throw $r.file }
  $p
}
Set-Location bindings/flutter
dart pub get
dart analyze
dart run example/import.dart "$d/native/libexreader.dll" ../../tests/fixtures/float-ruby.epub ../../tests/fixtures/float-vertical-rl.epub @paths
```

Rows 1–6 alternate a UTF-8 baseline with guarded asynchronous import. The next two are repository controls. Each remaining row times one isolate call after file read, including text transfer. Peak RSS in bytes is cumulative for the process. The host was also running other validation work. Do not rank devices or infer page display latency.
