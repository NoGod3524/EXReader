# Large images at high zoom

Page 14 of [2023.acl-long.405](https://aclanthology.org/2023.acl-long.405.pdf) contains a 10,240 × 6,400 RGB image. On `f9f6fdc11`, page widths of 640 and 1,200 pixels worked. At 2,000 pixels even a 256 × 256 crop could fail with `EXR_LIMIT`. The projected figure exceeded the preview size and the source exceeded the full-page display limit. Reducing the destination rectangle further could not reduce the source pixel count.

## What changed

Cropped PDF bitmap tiles can stream eligible 8-bit gray, RGB and three-channel ICC images through the Flate decoder. The source limit for this path is 16,384 pixels per edge and 67,108,864 pixels in total. The decoder checks cancellation and charges the compressed input, reduced output and every inflated channel for these large sources. The shared 256 MiB decode budget is unchanged.

Above 33,554,432 source pixels, the tile path selects a power-of-two reduction based on source dimensions. It rounds up both axes and keeps at most 4,194,304 filtered pixels. The paper’s 4 × 4 box filter yields a 2,560 × 1,600 texture. Every tile uses the same grid. The cache distinguishes previews, zoom tiles, full-page display, source extraction and separations.

Use [`exr_fixed_render_tile`](../../../docs/API.md#exr_fixed_render_tile) or [`renderTile`](../../../wasm/README.md#tiles-selection-and-links) for visible regions. Text and vector graphics retain the requested scale. Magnification can expose the loss of fine detail in a downsampled image. A rectangle covering the entire page uses the existing full-page limits. Image extraction and separations retain their original limits.

## Pixel checks

Native and WebAssembly assembled each region three times, with tile edges of 487, 512 and 1,280 pixels. Dimensions and RGBA digests agreed across all three grids and both readers. The two smaller widths also matched direct full-page renders. Coordinates are in pixels from the top left after scaling.

| Page width | Origin | Output | Pixels | SHA-256 of RGBA |
| ---: | --- | --- | ---: | --- |
| 640 | (0, 0) | 640 × 906 | 579,840 | `dd2d3eec55747d2992dde16e9c7961168e4c69fff6c82b2b8f93a5863caff405` |
| 1,200 | (0, 0) | 1,200 × 1,698 | 2,037,600 | `20cb84ba6a492bf51f8bd5845f910d396853b2fa3d247c5c7907720203a1c907` |
| 2,000 | (0, 0) | 2,000 × 2,829 | 5,658,000 | `fc7651e5405042dfca75ae588c604b83f905b0193dc206fd512ce90f50b02e83` |
| 6,000 | (2360, 1523) | 1,279 × 1,197 | 1,530,963 | `ddc44892b6f07c628554202b1c9b2af6a446ff5f778a3d8152f78405b819b70d` |
| 6,000 | (1739, 2957) | 1,333 × 1,191 | 1,587,603 | `674ad0d6233071737856588b6e3fdb8dc34893c41fcf0b65b2e0c92d0c75169d` |

The five checks cover 11,394,006 output pixels per grid, including two crops at the highest zoom. The [native regression](../../../tests/test_pdf_content_reads.py) also checks a synthetic striped image, checksum errors and source dimensions. The [Web regression](../../../tests/test_wasm_reader.mjs) checks the stripes directly and in a Worker. At quarter scale each four-column stripe remains distinct. The smaller preview returns the same uniform gray before and after zoom. Rendering a tile cannot change the full-page limit through the cache.

## Reproduce

Restore both public manifests and the reference font using the [corpus setup](README.md). Run these checks from the checkout. The tile check includes page 15 of the first cohort’s CMYK clipping case.

```sh
node tools/hell_corpus/check_display_tiles.mjs build/wild --large-flate
node tests/test_wasm_reader.mjs --require-extended --require-reader-pro
python -B tests/test_pdf_content_reads.py build/rel/libexreader.dll
```

The [1,000-file comparison](integration/README.md) records timings on the previous build. These zoom checks measure output correctness. The [input manifest](holdout/manifest.json) pins the public document, and the [replay](../check_display_tiles.mjs) pins the native image hashes. No public PDF bytes are stored here.
