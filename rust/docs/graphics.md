# Graphics and fonts in Rust

The `exreader-reflow` crate exposes the canvas, image codecs, font manager, shaping, hyphenation and page renderer. The tests use the original font and image files under `tests/fixtures`.

## Rendering contracts

- `render_page` produces one-channel grayscale. `render_page_color` produces straight RGBA. Both start on opaque white. `render_page_background` accepts a straight `0xRRGGBBAA` background. Grayscale initialization ignores its alpha.
- `Canvas::image`, `Canvas::image_cmyk` and the borrowed drawing sinks map a unit square to the destination. `draw_image` and `draw_image_cmyk` accept source-pixel coordinates for the fixed-page adapters.
- `get_sink_ex` exposes isolated, non-isolated and knockout groups, RGB, DeviceGray (`GROUP_GRAY`, `0x100`) and native DeviceCMYK (`GROUP_CMYK`, `0x200`) blend spaces, the whole-buffer hint (`GROUP_WHOLE_BUFFER`, `0x80`), clipping, soft masks and procedural painting. Non-isolated groups cannot switch back to RGB from Gray or CMYK, nor switch between Gray and CMYK. `begin_layer` always opens an isolated RGB group. Inside a DeviceGray group, painted colors and committed child groups are reduced to Rec.709 linear-light sRGB luminance while `image_space` and procedural `paint` sampling continue to report `GROUP_RGB`.
- When a clip is active and `GROUP_WHOLE_BUFFER` is not set, `begin_group` scans the clip under the canvas work budget and cancellation hook and crops the working buffer (along with inner clips and soft masks) whenever the non-empty clip box covers at most half the parent area; an empty clip produces a 1x1 working preview. Group commits apply the saved parent mask. Discard unwinds the group's inner scopes and releases layer and mask storage even after a sticky failure. Drawing failures persist through `take`. Use `try_bitmap` to check for a healthy surface before borrowing its pixels.
- `set_work_budget` controls cumulative raster work. Zero selects 268,435,456 units. `charge_work` lets a document adapter account for visible source decoding against the same budget. `paint` scans only the conservative dirty clip region, charges clip-scan and per-pixel work before invoking the sampler (rejecting an exhausted 256 MiB budget with zero samples), and polls cancellation per row. Layer storage and clip/soft-mask storage have separate byte limits.
- A `FontSet` owns its font inputs, variable coordinates, shaping results and raster cache. Reuse the same instance for warmup and rendering. `FontManager::create_font` returns the manager indices in fallback order. Embedded faces follow the base chain and can use a CSS family alias.
- `shape` and `shape_vertical` take 4–256 pixel sizes. `shape_for_layout` also accepts scaled sizes above zero through 4096 pixels. Hyphenation results keep UTF-8 byte ranges in the original word, including after normalization and case folding.

Text analysis uses ICU4X 2.2 properties and the [Unicode 17 line-breaking rules](https://www.unicode.org/reports/tr14/tr14-55.html#Algorithm). A unit test checks the raw line break opportunities. The public API intersects these with grapheme boundaries.

## CMYK display

The opt-in `icc` feature selects the bundled CMYK profile for the reflow canvas and the PDF page surface. Both use the same rules:

- A DeviceCMYK group stores and blends the four inks as floating-point values. The profile is applied when the group is committed to an RGB parent. The public canvas also converts each painted pixel for its live `bitmap` preview. The PDF surface has no preview and skips that step.
- RGB paint, a finished RGB child group and the RGB backdrop of a non-isolated ink group pass through the inverse transform. Images and child groups are rounded to 8-bit RGB first. Nested ink groups exchange inks without conversion.
- Both directions use the relative colorimetric intent with black point compensation.
- Each drawing thread opens the profile once and keeps its transforms, plus the last results for 256 forward and 256 inverse color slots, until the thread ends. This storage is not part of `memory_size` or the canvas budgets.
- A group commit that converts color charges 64 additional work units per painted pixel towards RGB and 96 towards CMYK.
- A failed profile or conversion fails the canvas operation. It does not fall back to device formulas.

## Regression coverage

| Test target | Cases |
| --- | --- |
| `graphics_tests` | RGB and CMYK groups, knockout and opacity, procedural paint, clip unions, fractional viewport edges, transformed dashed strokes, PNG, BMP, GIF, WebP, TIFF and AVIF |
| `group_storage` | `GROUP_WHOLE_BUFFER` and `GROUP_GRAY` validation, space switching, luminance conversion, 24 nested crop vs. whole-buffer equivalence cases, cropped soft-mask budgets, churn, clip-scan limits and cancellation |
| `icc_canvas` (`--features icc`) | Ink blending before display, knockout edges, image ink interpolation, RGB child groups and backdrops, thread agreement, commit limits and cancellation |
| `color_font_tests` | TTF and CFF paths, named variable instances, grapheme fallback, variation selectors, zero-width controls, invalid layout tables, COLR v0 and v1, sbix, CBDT, SVG and gzip SVG, cancellation and cache reuse |
| `font_manager_tests` | Localized names, collections, style order, supplementary coverage, embedded fonts, index reuse, corruption, changed and removed files |
| `unicode_text_tests` | Unicode 17 grapheme and line breaks, vertical orientation, 91,707 BiDi character cases and 770,241 BiDi class and direction combinations |
| `hyphen_patterns_tests` | Dictionary conflicts, compound levels, language-sensitive replacements, byte offsets and provider validation |

Run `cargo test -p exreader-reflow` from the Rust workspace. The fixed-page text scale check is in `cargo test -p exreader-fixed --lib scaled_text_keeps`.

## Compatibility limits

Without the `icc` feature, the canvas converts CMYK with device formulas. The canvas API accepts no other CMYK profile and always displays inks with the relative colorimetric intent. The font manager uses a Rust-specific checksummed index and rebuilds an incompatible cache. Changes are detected through file size and modification time.

The renderer uses Swash and Zeno for hinted masks, Skrifa for outlines and color data, and tiny-skia for vector coverage. Edge coverage, hinting and blend rounding can differ from a FreeType-based render. Pixel probes cover selected fixture locations. Different raster algorithms can also reach their work limits at different thresholds.

OpenType SVG glyphs accept self-contained paths and basic shapes. External references, scripts, embedded images, filters, CSS styles and SVG masks are rejected. COLR v1 supports source-over and the canvas blend modes. Other composite operators return an unsupported error.
