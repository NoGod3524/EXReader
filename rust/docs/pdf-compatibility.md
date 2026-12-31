# PDF Rendering Comparison

[compare_pdf.py](../crates/exreader-abi/tools/compare_pdf.py) compares
PDF rendering between two EXReader native libraries implementing the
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

# Extend the comparison to all pages with a separate baseline
python -B $tool --reference $ref --candidate $cand --extent 1024 --all-pages --output "$out\pages-1024.json"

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

By default the tool compares the first page of each fixture. With `--all-pages`,
the coordinator schedules the remaining pages using the page count returned
by the reference library (up to 10,000 per document). If the reference cannot
report page geometry, the initial request still counts as one case. Each
request opens the input afresh. The first case keeps the original path, and
later cases have one-based suffixes such as `deck.pdf#2`. The report includes
`page_scope: "all"` and `summary.input_files` in this mode. All other totals
including `total_fixtures` count cases. Baselines must use the same scope.
Reports without a scope field are first-page reports.

For each page request, both libraries are called in separate worker processes:

1. `exr_fixed_open_memory(EXR_PDF, data, size, NULL, ...)` with default options
   (no host fallback fonts), checking handle and `exr_error.code` contracts.
2. `exr_fixed_pages` for page count and requested page geometry (`bounds[4]`,
   `unit_scale`, `rotation`, `y_down`).
3. Page scale computed from reference geometry as
   `min(1.0, extent / (max(x1 - x0, y1 - y0) * unit_scale))` (`extent` in
   `8..4096`), then passed to the candidate when available.
4. `exr_fixed_render(doc, index, scale, NULL, ...)`, validating RGBA output
   invariants (`channels == 4`, `stride >= width * 4`, bounded pixel count),
   packing rows using `stride`, and freeing both `exr_bitmap` and
   `exr_fixed_document`.
5. Byte-level RGBA comparison of the packed buffers.

## Interpreting Results

Each request receives one classification in `cases` (and non-exact,
non-agreed-error entries appear in `differences`):

| Classification | Meaning |
| --- | --- |
| `exact` | Both rendered with matching geometry, dimensions, and RGBA bytes. |
| `pixel_diff` | Both rendered with matching geometry and dimensions, with RGBA differences recorded in `metrics`. |
| `agreed_non_renderable` | Both failed at the same stage with the same `exr_status` code and matching geometry. |
| `geometry_mismatch` | Page count or requested page geometry differed (pixel `metrics` are still attached when both rendered at matching dimensions). |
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
  requests (default `64`), enforce per-request `--timeout` (default `30s`), and
  apply `--memory-limit-mb` (default `768` MiB via Win32 Job Objects on Windows,
  best-effort `RLIMIT_AS` on POSIX). On a mid-batch crash or timeout, the
  coordinator retries that request alone in a fresh worker and continues the
  remaining requests.
- **Report hygiene**: Reports omit host paths, library paths, and raw native
  diagnostic strings. Temporary worker directories are removed after each batch.
- **Scope limits**: Comparisons use `exr_fixed_render` with `options = NULL`
  and no host fallback fonts. Tile rendering, custom
  budgets (`exr_fixed_render_ex`), passwords, streaming opens, text extraction,
  search, annotations, OCG layers, and signatures are outside this tool's scope.
  Agreement here covers raster output on the selected pages and scales.

## New pages and revisits

Run `benchmark_pdf.py` from the repository root inside a guarded verification
script. Supply absolute paths to the native and Rust SDKs.

```powershell
$tool = 'rust/crates/exreader-abi/tools/benchmark_pdf.py'
python -I -B $tool --reference $ref --candidate $new --runs 5 --output "$env:EXR_QA_DIR/pdf-ms.json"
python -I -B $tool --reference $ref --candidate $new --zoom --runs 3 --output "$env:EXR_QA_DIR/pdf-zoom.json"
python -I -B $tool --reference $ref --candidate $new --shared-stream --runs 5 --output "$env:EXR_QA_DIR/pdf-shared.json"
python -I -B $tool --reference $ref --candidate $new --object-stream --runs 5 --output "$env:EXR_QA_DIR/pdf-objects.json"
```

Each measured run opens a fresh in-memory document. The two libraries alternate
order after an initial warm-up. The report separates opening, the first render,
first visits to other pages and revisits. Frame hashes include the actual
pixel data, and dimensions, channels and stride are compared separately.
Each revisit must reproduce the initial frame. SHA-256 calculation and buffer
release are outside the render timer.

On the large fixtures the one-based page sequence is 1 through 6, 23, 82,
then 23 and 82 again. Single-page blend fixtures measure a cold render and
one revisit. The report keeps the individual page medians. A fast revisit
alone provides no evidence about the first visit to a different page.

The `--zoom` run uses pages 7, 8, 11, 12, 14, 20, 31, 56, 71 and 94 of all
three large files at 50%, 100% and 150%. It revisits pages 94, 56 and 7 at
each scale. These cases cover fractional round joins, dashed curves and
gradients that cross a rounding boundary inside one row.

The `--shared-stream` run generates 16, 128 and 512 page dictionaries that
refer to one 1 MiB content stream. It checks the first, middle and final
pages and returns to the first. Keep the content size fixed when comparing
the opening times. This isolates the cost of resolving repeated references.

The `--object-stream` run puts 16, 128, 512 or 2,048 page dictionaries in a
single compressed stream. The page width varies with the member index.
Checking the first, middle and final pages detects a reused page dictionary
or an incorrect offset. The reader retains one decoded object stream and
its member index if the combined allocation fits in 1 MiB.

When adjacent pages refer to the same parent, the geometry pass reuses
the inherited MediaBox and CropBox. It caches missing boxes too, since
looking up a missing CropBox can require reading the whole list of siblings.
Each child still applies its own overrides and intersection. The two
inherited boxes are discarded when the document finishes opening.

A valid cross-reference entry can select one of several versions of a
compressed member. A broken slot in an intact index fails the read.
When the index itself is broken, read recovery can reconstruct an unambiguous
stream. Neither recovery path authorizes editing the damaged input.

An immutable PDF handle can retain up to eight recent views and 24
sampled RGB images. The combined pixel budget is 8 MiB per document,
of which sampled images can use at most 4 MiB. At most four sampled
images may exceed 256 KiB each. A view hit returns caller-owned pixels.
An image hit applies the current clip and blend to the stored source.
For a uniform color under a varying gray mask, the cache keeps one RGB
value and one alpha byte per pixel. Other samples retain their RGBA bytes.
Explicit raster budgets, progress or cancellation callbacks, and mutable
page state bypass the shared cache. Closing the document releases it.

For a full, isolated RGB page, the renderer can use the output buffer as
the outer transparency group. It composites that group over the requested
paper before rendering annotations. Partial clips, non-isolated groups and
custom work limits still use separate storage. Both paths charge the same
layer and compositing budgets.

Page-tree traversal shares ordered dictionaries with the object cache. Inserting,
replacing or removing an entry detaches that dictionary. Nested dictionaries stay
shared until edited. A form update must preserve both the duplicate-key order and
the source spans of the original object. Raw content bytes are shared across
references to the same stream and held separately from editable metadata.

Large raster operations without callbacks can divide disjoint rows among up to
four workers. A baseline 4:2:0 JPEG still decodes coefficients in scan order.
Row bands start on 16-row boundaries and read neighboring chroma samples across
the boundary. Filtering and alpha compositing retain the same tap order. A
thread creation failure leaves the remaining rows to the calling thread.

The native reader can retry a failed baseline JPEG scan when an image
dimension exceeds 8,192 pixels. The retry requires a verified end of
entropy data and a known number of missing bits. The decoder rejects
restart sequences on this path, polls for cancellation and preserves
the input and bitmap budgets.

### Compound fill and stroke

The RGBA renderer blends fill and stroke against the same backdrop. The
stroke replaces the covered portion of the fill. The clip and soft mask
apply once to the combined result. A transparent component leaves the other
visible. In a knockout group a fully transparent pair retains its shape.

The `blend_rounding` tests check the reference RGBA frames at 0.75 scale
for `pdf-blend/compound.pdf` and `pdf-blend/primitives.pdf`. Separate
pixel checks identify changes at stroke corners and glyph edges. The
`pdf_draw_abi` tests replay the drawing commands on a canvas and compare
the result with direct rendering. Both white and transparent backgrounds
are covered at full size and at 0.75 scale for the compound path.

For a substitute font, a vector canvas preserves fractional edges using
ordinary path coverage. Raster output can use the glyph scan converter
when the fast text mask is unavailable. The `times_substitute` regression
checks coverage at two edges and compares the tile with the same crop
of the full page.

### Windows x64 release comparison

The Windows x64 release DLLs were built with ICC support. The SHA-256
prefixes were `0a82a8e044bc` for native `exreader.dll` and `4c57a8e025d2`
for Rust `exreader_abi.dll`. In `compare_pdf.py` the engines agreed on all
1,058 fixtures, including the 192-pixel previews of `pdf-blend/compound.pdf`
and `pdf-blend/primitives.pdf`.

| Selection | Cases | Identical RGBA images | Matching rejections | Changed pixels |
| --- | ---: | ---: | ---: | ---: |
| First page, extent 192 | 1,058 | 825 | 233 | 0 |
| First page, extent 1024 | 1,058 | 825 | 233 | 0 |
| All pages, extent 1024 | 1,430 | 1,184 | 246 | 0 |

Each row is a separate run. A matching rejection means the two engines
returned the same status at the same stage of opening or rendering.
