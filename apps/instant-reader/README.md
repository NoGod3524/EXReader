# EXReader Instant Reader

For the main desktop application, see [EXReader Desktop 2.0](../reader/desktop2/README.md).

Instant Reader is a standalone Windows desktop app built in C11 with Win32 and static EXReader components. It opens PDF, EPUB, TXT, HTML, CBZ, and DOCX through the native file picker, drag-and-drop, or a command-line path.

## Build and launch

Run these commands from the repository root in a Windows shell with CMake, Ninja, Python 3, and a configured C compiler.

```powershell
cmake -S . -B build/release -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build/release --target exreader-instant-reader
& .\build\release\apps\instant-reader\InstantReader.exe ".\tests\fixtures\sample.epub"
```

Double-click `Start-Instant-Reader.cmd` beside the executable to open an empty window. The launcher also accepts a document path. Use `cmake --install build/release --prefix build/instant-portable --component instant-reader` to stage the executable, launcher, and notices under `build/instant-portable/bin`.

After the `sdk-release` test passes, `python apps/instant-reader/bundle.py --build build/release` creates a local portable ZIP with the executable, launcher, and dependency licenses.

## Reading controls

| Control | Action |
| --- | --- |
| **Ctrl+O** | Open a document. **File → Recent files** shows the eight latest documents. |
| **J / K**, **PgDn / PgUp** | Next or previous page. |
| **Home / End**, **G** | Go to the first page, last page, or a numbered page. The page counter also opens the jump dialog. |
| **Ctrl+wheel**, **Ctrl+plus / minus**, **Ctrl+0** | Zoom or return to 100%. The zoom menu also offers Fit Page and Fit Width. |
| **Left drag**, **wheel** | Pan a zoomed page, scroll a tall page, or turn at its edge. |
| **F9** | Toggle the contents tree. Select an entry to jump to its page or heading. |
| **Ctrl+F**, **F3 / Shift+F3**, **Esc** | Find case-sensitive text, cycle through matches, or close the search bar. The selected match is highlighted on the page. |
| **F12** | Toggle the Engine HUD. The status bar shows source format, page count, document open time, last page render time, and peak process working set. |

**View** offers Light, Warm Sepia, and Dark. Reflow pages use engine style overrides and themed paper. Fixed pages use color transforms that invert text and paper in Dark and dim saturated illustrations. **Help → About** displays the engine version and MIT attribution.

The app remembers reading position for up to 2,048 files in `%LOCALAPPDATA%\EXReader\InstantReader.tsv`. Reflow documents store a section, page, and UTF-8 text offset so they can resume after zoom or DPI changes, including at image-only pages. Fixed documents store the page index. At extreme zoom, the viewer scales a raster capped at 5 million pixels and 3,200 pixels per side. The worker keeps up to three recent page rasters and prefetched neighbors within a 40 MiB cache budget. EPUB page counts fill in after the first paint. PDF search uses text already present in the PDF, including searchable OCR layers when supplied by the document.
