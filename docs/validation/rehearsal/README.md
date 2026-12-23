# Release rehearsal · public distribution on hold

Yinuo Xu · 2026-12-15

The local Windows and web packaging checks passed. No version, release tag, registry, signing credential or main branch was changed. The packages retain the 3.42.0 metadata and must not replace the earlier release.

| Local artifact | Bytes | Evidence |
| --- | ---: | --- |
| Windows SDK ZIP | 15,737,353 | C and C++ consumers, PDF page count and EPUB rendering |
| Windows Python wheel | 10,049,674 | Strict Twine metadata and 11 binding tests |
| Windows Node tarball | 5,656,068 | Five tests, npm and tar consumers |
| Web tarball | 1,335,526 | Offline install, RGBA output and TypeScript 5.9.3 |

[Windows results](windows.json) and [web results](web.json) include SHA-256, host, compiler and timing data. Windows documentation checks covered 532 public functions and 396 frozen contract functions. Both Python and Node consumers exercised PDF and EPUB. Source 59f23e963, packaging run at 57d24a732 for Windows. Only a cloud diagnostic script changed in between. The web consumer ran at 59f23e963. Use the [candidate procedure](../../RELEASE_READINESS.md), GCC 16.2.0, Ninja Release with EXR_BUILD_DX_BINDINGS enabled, a private venv and the recorded tools. Build all install targets before packaging. The first selective Windows build omitted aom.pc and examples, and installation failed. Rebuilding the missing targets resolved the failure.

## Evidence still required

* [PDF census](../blind-2/README.md), [fidelity](../blind-2/FIDELITY.md) and [performance](../blind-2/PERFORMANCE.md) retain failures. Neither corpus-wide parity nor universal speed leadership was established.
* [Lifecycle evidence](../../../tools/production_stress/evidence/13773b899/README.md) includes strict E1 and cycle passes. The local continuous session was stopped early. Only an uninterrupted lifecycle.mjs reading run with independent clock and process evidence qualifies. The cloud_reading.mjs smoke, probe and cumulative modes do not qualify.
* [500 EPUBs](../books/run-500/README.md) include six failures. [Flutter](../FLUTTER_READER.md) has desktop test coverage. Physical Android and Apple measurements, Apple packaging, signed binaries and distribution checks on all supported platforms remain open.
* Follow the existing [release controls](../../RELEASE_READINESS.md) for per-artifact license and SBOM checks, version approval, platform naming, signing and release authorization. Review the stacked branches before integration.
