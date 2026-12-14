# PDF paint and colour measurements

The [reader follow-up](quality.md) covers the EPUB memory gate, 56 paint controls and a Firefox pilot.

[33 controls before](controls-before.json) · [after](controls-after.json) · [8 colour cases before](icc-before.json) · [after](icc-after.json) · [9-trial follow-up](repeat.json) · [40 patch comparisons](mesh.json)

The [two-input and CMYK follow-up](grids.md) measures twenty more cases across the desktop and both browsers. The [integrated build](reader.md) repeats the main paint and colour cases after the changes to signatures, forms and text extraction.

## What changed

One cold process per document and engine runs one warm-up followed by five timed open-and-render trials. Each cell is the median of the document medians in milliseconds. A trial pairs open and render from the same iteration. The output includes the requested RGBA buffer. Text extraction, digest checks and teardown are outside the timer. The first row is a subset of the second. Each of the two shading examples is one file. The colour group combines two untagged images, a fill, a matte, three embedded-profile images and a rendering-intent page.

| Group | Files | Native before | Native after | WASM before | WASM after | PDF.js before | PDF.js after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Axial and radial | 12 | 7.62 | 2.39 | 10.15 | 4.07 | 2.72 | 2.78 |
| Vectors and shadings | 28 | 6.43 | 2.84 | 9.09 | 3.89 | 2.82 | 2.78 |
| DeviceCMYK tensor mesh | 1 | 31.47 | 4.64 | 36.56 | 7.41 | 6.50 | 6.50 |
| Constant two-input function | 1 | 11.43 | 1.15 | 13.72 | 1.65 | 4.49 | 4.24 |
| Colour cases | 8 | 2.85 | 1.96 | 4.21 | 2.85 | 2.10 | 2.10 |

The two runs use the same Windows host, GCC 16.2 Release, AVIF off, Node 26.0.0, PDF.js 6.5.438 and @napi-rs/canvas 1.0.13. Emscripten 4.0.21 built the WASM pair. Git revision `9749f189a` is the base for both runs. The after run measured the working tree. Each JSON file identifies the exact DLL, WASM, benchmark driver, PDF.js package and input manifest by digest. The binary digest can change in later feature commits.

Each triplet waits for CPU load of at most 25% before launch. Median CPU use during the triplets was 28.23% before and 25.60% after on the controls, 30.22% and 36.16% on the colour cases. The [second run](repeat.json) uses nine trials on six cases, preserving the original five-trial results above. It measured 5.25 / 6.45 / 6.93 ms for the CMYK mesh and 1.22 / 1.61 / 4.36 ms for the constant function, in Native / WASM / PDF.js order. The two tiling patterns still took about 8 ms Native and 10 ms WASM against 3.2–3.3 ms in PDF.js. The matte, RGB meshes and some rendering intents remain slower. Results depend on the host and workload.

## Rendering checks

* The first-order colour estimate on axial and nested radial runs uses bounds on local slope changes and radial curvature. It only writes a pixel when all four samples would round to the same final RGB bytes as the estimate. Uncertain pixels take the four-sample path. A tiled pattern reuses opaque identical samples only for non-overlapping cells. The 68 frozen gradients and 46 additional pattern, function and gradient cases match the original hashes in Native and WASM.
* A two-input function can be folded when its structure proves independence from both inputs. A rotated or partially covered edge keeps its original sampling grid. The constant example cannot predict the speed of a general calculator program.
* The pinned DeviceCMYK profile bytes are inflated once per library instance. Each context owns its transforms. Direct ICCBased images prepare the requested and relative intents. Indexed palettes keep their complete set. A display-only preview avoids building a transform it would never call.
* Only the CMYK mesh changed pixels out of the 41 inputs. Native and WASM agree on every input. SSIM against PDF.js on the mesh moved from 0.97086837 to 0.97088295. A single rectangular affine DeviceCMYK patch without a function or native ink output uses a 63 × 63 grid. Midpoint probes reject steep or poorly fitted cells. Other meshes retain per-sample conversion. The check against the former converter covers 40 Coons and tensor patches including reflected, transposed, high-contrast and random corners. Across 4,845,776 pixels, 107,431 changed, the largest observed RGB channel delta was 1/255 and mean absolute error was 0.00747 on the 0–255 scale. All alpha values matched. These measurements do not give a universal error bound.
* At integer placement and unit scale an opaque image can combine four bilinear samples with a separable [1, 6, 1]/8 filter. Byte rounding ties go through the original sampler. Native tests compare padded rows, translations, flips and alpha against the floating path and verify work accounting.

## Reproduce

Use the [benchmark setup](../README.md) with the standard 472-file corpus restored under `build/wild/corpus`. From the repository root, run the following for each measured build. Keep the matching WASM files in `wasm/`. The patch comparison reads the old WASM from the local Git object for `9749f189a`. The offline evidence checks run without a build or downloaded inputs.

```powershell
$common = @('--work','build/wild','--library','build/rel/libexreader.dll','--idle-percent','25')
$controls = 'vectors-shadings','fonts-multilingual/base14-times-bolditalic','real-samples/shading-function-inks','real-samples/shading-mesh6','real-samples/shading-mesh7','real-samples/shading-mesh7-cmyk'
$colour = 'images-compression/flate-cmyk-8','images-compression/flate-cmyk-16','real-samples/cmyk-fill','real-samples/matte-cmyk','real-samples/image-intent-default','real-samples/image-intent-perceptual','real-samples/image-intent-saturation','real-samples/intent-intents'
$extra = 'real-samples/shading-mesh7-cmyk','real-samples/shading-function-inks','vectors-shadings/pattern-colored','vectors-shadings/pattern-uncolored','real-samples/matte-cmyk','real-samples/intent-intents'
foreach ($name in 'controls','colour','extra') {
  $ids = Get-Variable -Name $name -ValueOnly
  $selection = $ids | ForEach-Object { '--only'; $_ }
  $n = if ($name -eq 'extra') {9} else {5}
  python -B tools/hell_corpus/run_benchmark.py @common --rounds $n @selection --out "build/wild/$name.json"
}
python -B tests/check_pdf_gradients.py --library build/rel/libexreader.dll
python -B tools/hell_corpus/mesh_quality.py --out build/wild/mesh.json
python -B tests/check_wild_corpus.py -k paint_performance
```
