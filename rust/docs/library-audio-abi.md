# Audio, SQLite Library, and Text Index C ABI

The Rust SDK exports all **135 of 135** public C ABI functions declared by [audio.h](../../include/exr/audio.h) (76), [library.h](../../include/exr/library.h) (50), and [textindex.h](../../include/exr/textindex.h) (9), backed by the pure-Rust `exreader-audio`, `exreader-library`, and `exreader-fixed` engines. Every exported symbol is checked at compile time against the generated contract aliases and verified against the DLL export table.

| Header | Exports | Engine backing | Runtime verification |
| --- | ---: | --- | --- |
| `audio.h` | 76 / 76 | `exreader-audio` + WinMM `waveOut` (Windows) | 76 / 76 imported across 13 original C hosts & examples (headless) |
| `library.h` | 50 / 50 | `exreader-library` (bundled SQLite + incremental BLOB I/O) + `exreader-fixed` | 50 / 50 imported across 11 original C hosts + public streaming check |
| `textindex.h` | 9 / 9 | `exreader-library` (SQLite FTS5 trigram + WAL) | 9 / 9 imported across 3 original C hosts |
| **Group total** | **135 / 135** | — | **135 / 135** imported and exercised |

## Scope and behavior

### Audio (`audio.h`, 76 exports)

- **Timeline and player (`exr_audio_*`, `exr_audio_player_*`)**: Immutable arena-backed timeline views (`title`, `tracks`, `chapters`, `syncs`), track/offset location, text-sync lookup, and stateful backend command orchestration (`LOAD`, `PLAY`, `PAUSE`, `SEEK`, `RATE`, `CLOSE`). Playback queries remain observable during command callbacks, including the final `CLOSE`.
- **Decoders and inspection (`exr_wave_*`, `exr_flac_*`, `exr_mp3_*`, `exr_aac_*`, `exr_m4b_*`, `exr_pcm_*`)**: Synchronous random-access interleaved `f32` decoding from paths, `exr_source` providers, and custom `exr_pcm_input` callbacks, plus bounded ISO-BMFF/M4B metadata, chapters, and cover inspection (`exr_m4b_inspect*`). Format view addresses remain stable even when a stream discovers its final frame count at EOF. Failed or cancelled reads clear caller output buffers and drop partial decoder cache state.
- **Time-stretch (`exr_stretch_*`)**: Pitch-preserving WSOLA time-stretching (`0.25x`–`4.0x`) with bounded push/pull frame limits (`65,536` frames) and deterministic reset/finish draining.
- **Native output (`exr_audio_output_*`)**: On Windows, `exr_audio_output_backend()` reports `"waveOut"` and opens the default system output via WinMM `waveOutOpen`/`waveOutPrepareHeader`/`waveOutWrite`/`waveOutPause`/`waveOutRestart`/`waveOutReset`/`waveOutUnprepareHeader`/`waveOutClose` without opening any device during backend enumeration or headless tests. On non-Windows targets it delegates to `exreader_audio::AudioOutput`.

### SQLite library and CBZ range streaming (`library.h`, 50 exports)

- **Schema and concurrency**: Native SQLite schema v7 with automatic transactional migrations from v1–v6, rollback on schema conflicts, foreign-key cascades, and `VACUUM INTO` backups. Each `exr_library` handle uses a thread-safe owner guard that serializes concurrent calls from distinct OS threads while rejecting same-thread callback reentrancy with `EXR_ARGUMENT`.
- **Incremental BLOB storage and range-backed CBZ**: `exr_library_import_source*` and `exr_library_import_file*` stream EPUB, CBZ, and PDF inputs into SQLite in 64 KiB chunks via `zeroblob` + incremental BLOB I/O with byte-exact deduplication (`*_unique`), cooperative cancellation before commit, and full transaction rollback on cancel, I/O error, locked DB, or read-only DB. File-backed PDF imports capture an immutable private disk-backed temporary snapshot (`O(1)` seekable reads, automatically closed and deleted on drop) so metadata parsing and BLOB writes observe the exact same bytes without whole-file heap allocation or quadratic SQLite overflow-page walks. `CbzDocument::open_source` parses central directories and probes image headers directly over seekable `ByteSource` ranges and decodes pages lazily on demand.
- **Stored sources and lifetime (`exr_library_source`, `exr_library_fixed_source`)**: Returned `exr_source` descriptors retain shared ownership of the underlying SQLite connection past `exr_library_close` (including `:memory:` databases), remain valid across metadata/progress writes through the owner, and permanently invalidate on owner book deletion (even if a row ID is reused) or any external connection commit. Invalidated or out-of-range reads return `0` without modifying caller buffers.
- **Aliased outputs and ownership**: `exr_library_note`, `exr_library_epub_note`, `exr_library_fixed_note`, and `exr_library_audio_bookmark` copy input descriptors before zeroing `*id`, supporting aliased `&input->id` updates while still clearing `*id` on errors. `exr_epub_location_free` releases both `path` and embedded `selector` arenas and clears the struct.

### Full-text index (`textindex.h`, 9 exports)

- **FTS5 + WAL engine**: Uses bundled SQLite with `ENABLE_FTS5` (`trigram case_sensitive 1` tokenizer), WAL journaling, and advisory `text_items_zero` index for NUL-containing payloads.
- **Streaming replacement (`exr_text_index_replace`)**: Pulls parts lazily through an iterator over the host `exr_text_part_fn` callback, passing `context` verbatim without assuming ownership. Borrowed `id` and `text` buffers are copied before any subsequent invocation. Callback error status (including `EXR_OK` with non-`EXR_OK` `error->code`), invalid `found` flags, duplicate part IDs, size limits, invalid UTF-8, and final-progress cancellation before commit all roll back the transaction atomically while an independent reader still observes the prior WAL snapshot. Reentrant operations on the active handle are rejected with `EXR_ARGUMENT`.

## Verification evidence (Windows x64, MSVC)

### Rust checks

- `cargo clippy --locked --no-deps -p exreader-audio -p exreader-library -p exreader-fixed -p exreader-abi --all-targets -- -D warnings`: **0 warnings / 0 errors**.
- `cargo test --locked -p exreader-audio -p exreader-library -p exreader-fixed -p exreader-abi`: **67 / 67 passed** (`exreader-abi`: 11, `exreader-audio`: 13, `exreader-fixed`: 28, `exreader-library`: 15 including `range_import::bounded_directory_and_blob_io` verifying sparse 16 MiB gap CBZ directory/BLOB I/O and mid-stream cancellation).

### ABI contracts and symbol parity

- DLL export audit against `include/exr/*.h`: **532 / 532** public SDK symbols exported (`audio.h` 76/76, `library.h` 50/50, `textindex.h` 9/9, 0 unknown symbols).
- C++ signature and C/Rust layout verification: matched **532** function declarations, **40** callback signatures, **176** concrete records, and **994** field types and offsets.
- Static archive (`EXR_STATIC` + `exreader_abi.lib` with `userenv.lib ws2_32.lib bcrypt.lib ntdll.lib advapi32.lib shell32.lib winmm.lib`): compiled and passed `test_abi.c` (9 checks), `test_audio_output.c` (17 checks, headless), `test_textindex_component.c`, and `test_library_component.c`.
- `tests/test_dll_unload.c`: passed 64 DLL unload checks against `exreader_abi.dll`.

### Original C hosts against `exreader_abi.dll`

All 35 scenarios across 31 unmodified original C hosts and examples compiled with MSVC and linked solely against `exreader_abi.dll.lib` (plus static `miniz`, `expat`, and `sqlite3` test harness libraries where the host calls them directly) passed **35 / 35** with **100% import coverage** across `audio.h` (76/76), `library.h` (50/50), and `textindex.h` (9/9):

- **ABI & Audio (headless, no `--device`)**: `test_abi` (9), `test_audio` (58), `test_audio_player` (116), `test_audio_output` (17; `waveOut`), `test_stretch` (4,949,472), `test_wave` (8,076), `test_flac` (5,659), `test_mp3` (65,543), `test_aac` (239,859), `test_m4b` (179,079), `test_m4b_metadata` (9,559), `test_pcm` (129), `examples/wave.c`, `examples/pcm.c`.
- **Text Index**: `test_textindex_component`, `test_text_source` (139 checks, under strict process timeout), `test_text_index` (343).
- **SQLite Library**: `test_library_component` (`/DEXR_TEST_PDF=1`), `test_cover_import` (97), `test_note_limit` (74), `test_audio_library` (90), `test_anchor_library` (282), `test_progress_library` (131), `test_reanchor_library` (135), `test_fixed_library` (137), `test_library_unique` (4,375 including concurrent multi-thread handle sharing), `test_library_epub_storage` (2,765), `test_library_source` (`/DEXR_SOURCE_SQLITE_FIXTURES=1 /DEXR_SOURCE_FIXED_READER=1`, 23,859).
- **CBZ & SSML**: `test_cbz` (66,368), `test_cbz_formats` (9,174), `test_ssml` (`structure`: 47, `chunks`: 185, `omissions`: 62, `contracts`: 24, `parts`: 30).
- **Public streaming library probe**: 78 checks covering >128 MiB PDF file streaming import/dedup/`fixed_source`/`fixed_note`, 7-byte short reads, overread/EOF/cancel rollbacks, legacy `exr_fixed_open_options` prefix, locked/read-only SQLite rollbacks, and one-past-last fixed position clamping.

## Known limitations and boundaries

- **Physical audio playback**: Automated verification exercises `exr_audio_output_*` headlessly (validation and backend identification without `--device`); live speaker playback through WinMM `waveOut` is not invoked in CI.
- **White-box `tests/test_library_stream.c`**: The original C file includes private C internals (`../src/base_internal.h` for `exr_map_file_snapshot`/`exr_map_file`/`exr_unmap`), so it cannot link against a public-only DLL unmodified. All public-API streaming behaviors from that suite are verified via the public streaming C probe and `crates/exreader-library/tests/range_import.rs`. Both `exr_fixed_open` and `exr_library_import_file` with `exr_library_fixed_source` support streaming PDF files larger than 128 MiB through `INT32_MAX` bytes. The path API keeps the file open for bounded range reads above 128 MiB. The in-memory PDF API retains its 128 MiB limit.
- **Windows static linking**: Hosts linking `exreader_abi.lib` statically with `EXR_STATIC` on Windows must include `winmm.lib` alongside the standard Rust Windows system libraries.
