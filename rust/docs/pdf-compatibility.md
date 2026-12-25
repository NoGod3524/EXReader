# PDF Rendering Comparison

[compare_pdf.py](../crates/exreader-abi/tools/compare_pdf.py) compares
first-page PDF rendering between two EXReader native libraries implementing the
public C ABI (`exr_fixed_*`). It uses only the Python standard library, checks
`exr_abi_version()` against [version.h](../../include/exr/version.h), and reuses
the public `ctypes` definitions from [native.py](../../showcase/native.py).

## Running

Run from the repository root with 64-bit Python 3.11+ on Windows (or POSIX with
matching shared libraries):

```powershell
$tool = 'rust/crates/exreader-abi/tools/compare_pdf.py'
$ref  = 'path\to\reference\exreader.dll'
$cand = 'path\to\candidate\exreader_abi.dll'
$out  = 'path\to\reports'

# Compare a subset by fixture prefix
python -B $tool --reference $ref --candidate $cand --extent 192 --prefix pdf-color/ --output "$out\pdf-color-192.json"

# Compare all repository PDF fixtures at extent 192 or 1024
python -B $tool --reference $ref --candidate $cand --extent 192 --output "$out\full-192.json"
python -B $tool --reference $ref --candidate $cand --extent 1024 --output "$out\full-1024.json"

# Check for regressions against a previously saved report
python -B $tool --reference $ref --candidate $cand --extent 192 --baseline "$out\full-192.json" --output "$out\check-192.json"

# Strict mode: exit nonzero if any renderable fixture is not bit-exact
python -B $tool --reference $ref --candidate $cand --extent 192 --prefix pdf-color/ --strict
```

Omit `--output` to print the JSON report to stdout. Use `--manifest <file>` to
run a custom newline-delimited list of POSIX paths relative to `--fixtures`, and
`--scratch-dir <dir>` to override the system temporary directory for per-worker
scratch folders.

## Running Tests

The test suite in [test_compare_pdf.py](../crates/exreader-abi/tools/test_compare_pdf.py)
runs all unit tests unconditionally and skips native integration tests unless
both library paths are provided via environment variables:

```powershell
# Unit tests only (native integration tests are skipped)
python -B -m unittest discover -s rust/crates/exreader-abi/tools -p test_compare_pdf.py -v

# Unit and native integration tests
$env:EXREADER_REFERENCE_DLL = 'path\to\reference\exreader.dll'
$env:EXREADER_CANDIDATE_DLL = 'path\to\candidate\exreader_abi.dll'
python -B -m unittest discover -s rust/crates/exreader-abi/tools -p test_compare_pdf.py -v
Remove-Item Env:EXREADER_REFERENCE_DLL, Env:EXREADER_CANDIDATE_DLL
```

Setting only one of `EXREADER_REFERENCE_DLL` or `EXREADER_CANDIDATE_DLL`, or
pointing either variable at a missing file or directory, causes the integration
tests to fail with an error rather than skip.

## What Is Compared

Fixtures default to the 1,058 PDFs under `tests/fixtures/`, discovered via
`git ls-files` in a Git checkout (ignoring untracked files) with a deterministic
filesystem walk fallback when Git metadata is absent (such as in a release
source tarball).

For each fixture, both libraries are called in separate worker processes:

1. `exr_fixed_open_memory(EXR_PDF, data, size, NULL, ...)` with default options
   (no host fallback fonts), checking handle and `exr_error.code` contracts.
2. `exr_fixed_pages` for page count and page `0` geometry (`bounds[4]`,
   `unit_scale`, `rotation`, `y_down`).
3. Page scale computed from reference geometry as
   `min(1.0, extent / (max(x1 - x0, y1 - y0) * unit_scale))` (`extent` in
   `8..4096`), then passed to the candidate when available.
4. `exr_fixed_render(doc, 0, scale, NULL, ...)`, validating RGBA output
   invariants (`channels == 4`, `stride >= width * 4`, bounded pixel count),
   packing rows using `stride`, and freeing both `exr_bitmap` and
   `exr_fixed_document`.
5. Byte-level RGBA comparison of the packed buffers.

## Interpreting Results

Each fixture receives one classification in `cases` (and non-exact,
non-agreed-error entries appear in `differences`):

| Classification | Meaning |
| --- | --- |
| `exact` | Both rendered with matching geometry, dimensions, and RGBA bytes. |
| `pixel_diff` | Both rendered with matching geometry and dimensions, with RGBA differences recorded in `metrics`. |
| `agreed_non_renderable` | Both failed at the same stage with the same `exr_status` code and matching geometry. |
| `geometry_mismatch` | Page count or page `0` geometry differed (pixel `metrics` are still attached when both rendered at matching dimensions). |
| `size_mismatch` | Both rendered, but output bitmap dimensions differed. |
| `status_mismatch` | Reference and candidate disagreed on stage or `exr_status`. |
| `failure` | Worker timeout, crash, protocol error, or ABI contract violation. |
| `missing` / `blocked` | Listed fixture file was absent or rejected by path, symlink, or 16 MiB size guards. |

Key `summary` counters:

- `common_renderable`: `exact + pixel_diffs` (fixtures rendered at matching
  geometry and dimensions by both libraries).
- `peak_le_1` / `peak_le_2`: count of `common_renderable` fixtures whose maximum
  per-channel delta is at most `1` or `2` (including `exact` matches).
- `max_peak_channel_diff`, `total_changed_channels`, `total_changed_pixels`,
  `total_abs_error`: aggregate RGBA differences across all `pixel_diff` cases.
- Per-case `metrics` also include `mean_abs_error` (average absolute channel
  delta across all `width * height * 4` channels).

Exit codes:

- `0`: zero `missing`, `blocked`, `failure`, `status_mismatch`,
  `geometry_mismatch`, and `size_mismatch` cases; zero regressions when
  `--baseline` is provided; and zero `pixel_diff` cases when `--strict` is set.
- `1`: any hard mismatch, failure, missing/blocked input, baseline regression,
  or (with `--strict`) any `pixel_diff`.
- `2`: invalid arguments, unreadable library, ABI version mismatch, empty
  fixture selection, or incompatible baseline (such as mismatched `extent`).

## Isolation and Scope Limits

- **Process isolation**: Reference and candidate libraries always load in
  separate worker subprocesses (`os.add_dll_directory` + `ctypes.CDLL` on
  Windows), so identical DLL basenames in separate directories do not collide.
- **Resource bounds and recovery**: Workers recycle every `--batch-size`
  fixtures (default `64`), enforce per-fixture `--timeout` (default `30s`), and
  apply `--memory-limit-mb` (default `768` MiB via Win32 Job Objects on Windows,
  best-effort `RLIMIT_AS` on POSIX). On a mid-batch crash or timeout, the
  coordinator retries that fixture alone in a fresh worker and continues the
  remaining fixtures.
- **Report hygiene**: Reports omit host paths, library paths, and raw native
  diagnostic strings. Temporary worker directories are removed after each batch.
- **Scope limits**: Only page `0` via `exr_fixed_render` with `options = NULL`
  and no host fallback fonts is tested. Multi-page rendering, tiles, custom
  budgets (`exr_fixed_render_ex`), passwords, streaming opens, text extraction,
  search, annotations, OCG layers, and signatures are outside this tool's scope.
  Agreement here reflects first-page raster output on the selected fixtures
  only.
