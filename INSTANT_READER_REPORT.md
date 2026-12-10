# EXReader Instant Reader

Yinuo Xu · 10 December 2026

Instant Reader is a standalone Windows desktop app built in C11 with Win32 and static EXReader components. It opens PDF, EPUB, TXT, HTML, CBZ, and DOCX through the native file picker, drag-and-drop, or a command-line path.

## Build and launch

Run these commands from the worktree in a Windows shell with CMake, Ninja, Python 3, and a configured C compiler.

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

## Windows measurements

Release x64 on Windows 11 Home build 26300, Intel Core Ultra 7 256V, and WinLibs GCC 16.2.0. Each row reports the median of nine fresh processes. The test reused the system file cache and started with an empty reader profile for each process.

| Workload | Process start → window paint (ms) | Document open (ms) | First engine render (ms) | Open request → page paint (ms) | Cached turn (ms) | Peak RSS (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Empty window | 76.21 | — | — | — | — | 10.90 |
| `pdf-public.pdf`, 5 pages | 95.74 | 0.570 | 1.707 | 19.45 | 0.074 | 23.48 |
| `toc-split.epub`, 4 pages at the test viewport | 83.68 | 2.603 | 0.499 | 46.82 | 0.074 | 57.96 |

Document open and render timings use the Windows performance counter around the engine calls. Open-to-paint includes lazy Windows font loading, layout, and delivery to the Win32 paint handler. The turn timing runs from navigation input to receipt of the prefetched frame. All 18 measured turns used a prefetched frame. Peak RSS is the process's Windows peak working set through the launch test, including the search and theme changes in the document runs.

The executable is **7.29 MiB**. The local portable ZIP is **3.42 MiB** and includes the launcher and licenses. Windows supplied every DLL imported by the executable.

## Verification

```powershell
cmake -S . -B build/release -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_BUILD_FUZZ=ON
cmake --build build/release --parallel 8
ctest --test-dir build/release -V -R instant-reader
ctest --test-dir build/release --output-on-failure -j 6
python tools/abi/check_exports.py --allow-extra build/release/libexreader.dll
```

- **Full Release CTest** passed 597/597 tests in 438.96 seconds, covering all 595 existing tests with fuzzing enabled and both showcase tests.
- **Engine smoke** opened, paginated, and rendered all six formats. It checked themed pixels, match bounds, jumps, the absence of a CBZ text layer, and direct and named PDF bookmark destinations. The MSVC Debug run completed 24 repeated PDF and EPUB cycles with an unchanged Windows handle count and zero new live CRT normal heap blocks.
- **Windows launch** ran the executable from an isolated folder with a system-only PATH. It verified PerMonitorV2, five clean GUI process exits, cached navigation, search overlays, an EPUB outline, position restore, a Unicode filename opened through `WM_DROPFILES`, and empty stdout and stderr.
- **Portable ZIP** passed its archive integrity check. The extracted `Start-Instant-Reader.cmd` launched the GUI from a folder with spaces and a system-only PATH.
- **C11 ABI** matched all 497 entries in the generated export list exactly. The installed SDK release test passed, including relocation and the README quickstart.
