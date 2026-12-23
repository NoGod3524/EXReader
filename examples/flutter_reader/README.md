# Flutter local document preview

Yinuo Xu · 2026-12-15

This small native-only host accepts PDF, EPUB and UTF-8 TXT. It uses the local EXReader Dart package. Reflow previews use the extracted plain text and Flutter TextPainter pagination. The native CJK layout tests exercise a separate API. PDF previews use EXReader RGBA, 1,200 px wide, with zoom and pan on the copied bitmap. Text search is exact, across the reflow text or within the current PDF page. A PDF with unavailable text still renders. Reopening the same bytes restores the last saved page or character offset using a content digest. File bytes and paths are not saved by the app.

Cancel discards late picker and rendering results. An already running native call finishes and frees its objects on the isolate. A new PDF request reopens the document. The preview limits files to 32 MiB and reflow text to 500,000 UTF-16 units. Full-book pagination can stall the UI on long input. Use a trusted SDK binary appropriate for the host. Never supply a library from the document picker.

## Test on Windows

From this directory, with Flutter 3.50.3 and the x64 SDK on disk, set EXR_DLL to the absolute path to exreader.dll. The assets come from the repository, including the font license.

~~~powershell
New-Item -ItemType Directory -Force assets
Copy-Item ../../bindings/assets/NotoSans* assets/
flutter pub get
flutter analyze --no-pub
flutter test --no-pub --dart-define="EXREADER_LIB=$env:EXR_DLL"
~~~

The widget tests use real EXReader calls, a supplied picker and in-memory preferences. The fixture root defaults to ../.. and can be set with EXR_TEST_ROOT. For an interactive build generate the platform shell in a disposable copy with flutter create --platforms=windows --project-name exreader_preview . and keep this lib, pubspec and test tree. Windows plugin builds require symbolic link support. For Android supply libexreader.so from the matching SDK in the host's ABI directory. Apple embedding and signing require a separate platform build. No store package is included.
