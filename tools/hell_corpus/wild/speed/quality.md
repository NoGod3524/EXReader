# Reader memory and paint follow-up

## EPUB memory

The [registered Xeon 8573C run](https://github.com/NoGod3524/EXReader/actions/runs/49138222706)
on `4b6de2666` passed the E1 check. Pride and Prejudice used 46,104,576 peak RSS bytes
at P95. The registered limit was 49,522,892. Two earlier
[main](https://github.com/NoGod3524/EXReader/actions/runs/49112250546/attempts/1)
[runs](https://github.com/NoGod3524/EXReader/actions/runs/49113213854/attempts/1)
had measured 49,704,960. Alice's sequential render time produced one soft warning.
The change transfers ownership of the loaded font, trims stale image entries before a
decode and reuses the decoded plane storage during JPEG expansion. The suite's limits
and expected outputs are unchanged.

## Paint controls

[Native and Node](quality-node.json) · [Chrome](quality-chrome.json) ·
[Firefox](quality-firefox.json) · [Previous build](reader.md)

Each value is the median of the per-file median open plus render times, in milliseconds.
The 56 files use one warm-up and five trials. Each desktop engine starts a new process
for each file. The browsers rotate the reader order. Gradients and patterns are subsets
of the 28 vectors. A single patch and a constant function describe those two examples
only. Node uses v26.0.0 and @napi-rs/canvas 1.0.13. Both browsers use headless
Playwright and PDF.js 6.5.438. The result files record the SHA-256 digests of the
measured binaries in the working tree based on `4b6de2666`.

| Group | Files | Native | Node WASM | Node PDF.js | Chrome | Worker | Chrome PDF.js | Firefox | Worker | Firefox PDF.js |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Axial and radial | 12 | 2.18 | 3.38 | 2.60 | 2.84 | 3.08 | 9.93 | 3.92 | 4.33 | 9.14 |
| Vectors and shadings | 28 | 2.43 | 3.51 | 2.60 | 2.58 | 3.01 | 9.54 | 3.57 | 4.18 | 9.47 |
| CMYK mesh | 1 | 4.48 | 6.91 | 5.85 | 4.47 | 4.72 | 11.43 | 5.20 | 4.98 | 9.12 |
| Constant function | 1 | 1.53 | 0.37 | 3.81 | 0.34 | 0.48 | 15.41 | 0.44 | 0.78 | 13.76 |
| Patterns | 2 | 5.00 | 6.79 | 3.48 | 6.30 | 7.29 | 8.04 | 5.82 | 6.48 | 6.60 |
| Colour controls | 8 | 1.85 | 2.62 | 2.07 | 1.98 | 2.35 | 21.33 | 2.77 | 3.24 | 12.19 |

All six EXReader modes matched the reference pixel and normalized text hashes.
Node WASM still trails its PDF.js peer on the first three groups. The native
constant case rose from 1.45 to 1.53 ms between studies. Absolute timings vary
with host load and engine warm-up.

The reader reuses bounded simple-font outlines per paint, bins small fills and
certifies uniform pattern interiors before skipping repeated samples. For gradients
it precomputes ranges that preserve output byte rounding. It reuses a single idle
built-in display transform in single-threaded Web instances. Custom profiles stay
document-local. The [raster checks](../../../../tests/check_pdf_gradients.py)
cover 336 cases including mirrored tiles, partial opacity, thin gaps and clipped ramps.
The 40 DeviceCMYK patches in `mesh_quality.py` also matched the previous reader byte for byte.

## Selected public documents

A [Firefox pilot](quality-pilot.json) repeated three timed trials on eight previously
inspected documents covering 120 pages. Direct WASM, Worker and PDF.js medians across
documents were 326.70, 339.41 and 441.92 ms. Both EXReader modes were faster than
PDF.js on all eight. Compared to the [earlier Firefox run](../browser/firefox-public.json),
direct time fell on seven. P94-1007 rose from 435.3 to 475.4 ms. Each EXReader image
and text hash matched the earlier direct result. The selection cannot estimate a
win rate for the full collection.

Run `python -B tools/hell_corpus/paint_report.py` to verify the inputs, timing
protocol, output hashes and table values offline. To repeat the trials, follow the
[corpus instructions](../README.md), reuse each file's `run.selection` as repeated
`--only` arguments, and pass the output directory to `paint_report.py --folder`.
The pilot uses the public suite in Firefox. The other three use the standard suite.
