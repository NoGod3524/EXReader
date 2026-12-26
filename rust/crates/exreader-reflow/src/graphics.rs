// SPDX-License-Identifier: MIT

//! Immediate-mode 2D graphics canvas and multi-format image decoder mirroring
//! `include/exr/graphics.h` and `src/canvas.c` / `src/blend.c` / `src/image_formats.c`.

use std::io::Cursor;

use exreader_core::bitmap::{Bitmap, PixelFormat};
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, ImageDecoder, ImageFormat, ImageReader};
use tiff::decoder::{Decoder as TiffDecoder, DecodingResult as TiffResult};

/// Maximum image frames/pages accepted by `image_page_count` / `decode_image_page`.
pub const MAX_IMAGE_PAGES: usize = 4_096;
/// Maximum image width or height accepted by image decoding (`graphics.h`).
pub const MAX_IMAGE_DIM: u32 = 8_192;
/// Maximum total pixels accepted by image decoding (`graphics.h`).
pub const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;

/// 2D floating-point path point (`exr_path_point`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PathPoint {
    /// Horizontal coordinate.
    pub x: f64,
    /// Vertical coordinate.
    pub y: f64,
}

impl PathPoint {
    /// Construct a point from `(x, y)`.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Path command verb (`exr_path_verb`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum PathVerb {
    /// Start a new subpath at `points[0]`.
    Move = 0,
    /// Straight segment to `points[0]`.
    Line = 1,
    /// Quadratic Bézier with control `points[0]` and end `points[1]`.
    Quad = 2,
    /// Cubic Bézier with controls `points[0]`, `points[1]` and end `points[2]`.
    Cubic = 3,
    /// Close the current subpath back to its start.
    Close = 4,
}

/// One path segment (`exr_path_segment`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSegment {
    /// Segment verb.
    pub verb: PathVerb,
    /// Control and destination points (unused slots zeroed).
    pub points: [PathPoint; 3],
}

impl PathSegment {
    /// Move to `(x, y)`.
    pub const fn move_to(x: f64, y: f64) -> Self {
        Self {
            verb: PathVerb::Move,
            points: [
                PathPoint::new(x, y),
                PathPoint::new(0.0, 0.0),
                PathPoint::new(0.0, 0.0),
            ],
        }
    }

    /// Line to `(x, y)`.
    pub const fn line_to(x: f64, y: f64) -> Self {
        Self {
            verb: PathVerb::Line,
            points: [
                PathPoint::new(x, y),
                PathPoint::new(0.0, 0.0),
                PathPoint::new(0.0, 0.0),
            ],
        }
    }

    /// Quadratic Bézier segment.
    pub const fn quad_to(cx: f64, cy: f64, x: f64, y: f64) -> Self {
        Self {
            verb: PathVerb::Quad,
            points: [
                PathPoint::new(cx, cy),
                PathPoint::new(x, y),
                PathPoint::new(0.0, 0.0),
            ],
        }
    }

    /// Cubic Bézier segment.
    pub const fn cubic_to(c1x: f64, c1y: f64, c2x: f64, c2y: f64, x: f64, y: f64) -> Self {
        Self {
            verb: PathVerb::Cubic,
            points: [
                PathPoint::new(c1x, c1y),
                PathPoint::new(c2x, c2y),
                PathPoint::new(x, y),
            ],
        }
    }

    /// Close subpath.
    pub const fn close() -> Self {
        Self {
            verb: PathVerb::Close,
            points: [PathPoint::new(0.0, 0.0); 3],
        }
    }
}

/// Fill rule (`exr_fill_rule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FillRule {
    /// Non-zero winding rule.
    #[default]
    NonZero,
    /// Even-odd parity rule.
    EvenOdd,
}

/// Stroke end cap (`exr_line_cap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineCap {
    /// Flat butt cap.
    #[default]
    Butt,
    /// Semicircular round cap.
    Round,
    /// Projecting square cap.
    Square,
}

/// Stroke corner join (`exr_line_join`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineJoin {
    /// Sharp miter join clamped by `miter_limit`.
    #[default]
    Miter,
    /// Circular round join.
    Round,
    /// Flat bevel join.
    Bevel,
}

/// Stroke geometry options (`exr_path_stroke`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathStroke {
    /// Stroke width in path space.
    pub width: f64,
    /// Miter limit ratio.
    pub miter_limit: f64,
    /// Line cap style.
    pub cap: LineCap,
    /// Line join style.
    pub join: LineJoin,
}

impl Default for PathStroke {
    fn default() -> Self {
        Self {
            width: 1.0,
            miter_limit: 10.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
        }
    }
}

/// Grayscale luminance mask mode (`EXR_MASK_GRAY`).
pub const MASK_GRAY: u32 = 1;
/// Alpha mask mode (`EXR_MASK_ALPHA`).
pub const MASK_ALPHA: u32 = 2;

/// Image paint layer with optional mask and matte removal (`exr_image_layer`).
#[derive(Debug, Clone)]
pub struct ImageLayer {
    /// Source RGBA or grayscale pixels.
    pub bitmap: Bitmap,
    /// Optional soft/luminance mask.
    pub mask: Option<Box<ImageLayer>>,
    /// Bilinear interpolation when `true`, nearest-neighbor when `false`.
    pub interpolate: bool,
    /// `MASK_GRAY` or `MASK_ALPHA` (0 defaults to `MASK_ALPHA`).
    pub mask_mode: u32,
    /// Optional preblend RGB matte color in `[0.0, 1.0]` to remove.
    pub matte: Option<[f64; 3]>,
}

/// Fill path flag (`EXR_DRAW_FILL`).
pub const DRAW_FILL: u32 = 1;
/// Stroke path flag (`EXR_DRAW_STROKE`).
pub const DRAW_STROKE: u32 = 2;

/// Path draw style (`exr_draw_style`).
#[derive(Debug, Clone, PartialEq)]
pub struct DrawStyle {
    /// Fill color as straight `0xRRGGBBAA`.
    pub fill: u32,
    /// Stroke color as straight `0xRRGGBBAA`.
    pub stroke: u32,
    /// Bitmask of `DRAW_FILL` and `DRAW_STROKE`.
    pub flags: u32,
    /// Path fill rule.
    pub rule: FillRule,
    /// Stroke parameters.
    pub line: PathStroke,
    /// Optional dash pattern lengths.
    pub dashes: Vec<f64>,
    /// Starting offset into `dashes`.
    pub dash_phase: f64,
    /// Optional override matrix defining stroke widths/dashes.
    pub stroke_matrix: Option<[f64; 6]>,
}

impl Default for DrawStyle {
    fn default() -> Self {
        Self {
            fill: 0x0000_00ff,
            stroke: 0x0000_00ff,
            flags: DRAW_FILL,
            rule: FillRule::NonZero,
            line: PathStroke::default(),
            dashes: Vec::new(),
            dash_phase: 0.0,
            stroke_matrix: None,
        }
    }
}

/// ISO 32000 RGB component blend modes (`exr_blend_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum BlendMode {
    /// Normal source-over blending.
    #[default]
    Normal = 0,
    /// Multiply.
    Multiply = 1,
    /// Screen.
    Screen = 2,
    /// Overlay.
    Overlay = 3,
    /// Darken.
    Darken = 4,
    /// Lighten.
    Lighten = 5,
    /// Color dodge.
    ColorDodge = 6,
    /// Color burn.
    ColorBurn = 7,
    /// Hard light.
    HardLight = 8,
    /// Soft light.
    SoftLight = 9,
    /// Difference.
    Difference = 10,
    /// Exclusion.
    Exclusion = 11,
    /// Non-separable Hue.
    Hue = 12,
    /// Non-separable Saturation.
    Saturation = 13,
    /// Non-separable Color.
    Color = 14,
    /// Non-separable Luminosity.
    Luminosity = 15,
}

/// Isolated transparency group flag (`EXR_GROUP_ISOLATED`).
pub const GROUP_ISOLATED: u32 = 1;
/// Knockout transparency group flag (`EXR_GROUP_KNOCKOUT`).
pub const GROUP_KNOCKOUT: u32 = 2;

/// Canvas configuration (`exr_canvas_config`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanvasConfig {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Output channels (`0` or `4` -> RGBA8, `1` -> Gray8).
    pub channels: u32,
    /// Initial background color as straight `0xRRGGBBAA`.
    pub background: u32,
    /// Maximum aggregate mask/layer buffer budget in bytes (`0` -> 64 MiB).
    pub mask_budget: usize,
}

impl CanvasConfig {
    /// Create a default white RGBA canvas config.
    pub fn rgba(width: u32, height: u32, background: u32) -> Self {
        Self {
            width,
            height,
            channels: 4,
            background,
            mask_budget: Limits::DEFAULT_LAYER_BUDGET,
        }
    }
}

mod canvas;
mod display;
mod raster;
mod sink;
pub use canvas::{
    ALPHA_CONSTANT_SHAPE, ALPHA_IMAGE_SHAPE, Canvas, GROUP_CMYK, GROUP_GRAY, GROUP_RGB,
    GROUP_WHOLE_BUFFER,
};
pub use sink::{DrawSink, DrawSinkEx, DrawState, PaintSample, PaintSource};

/// Composite straight RGB source over straight RGBA destination with ISO 32000 blend mode.
pub fn composite_pixel(dst: [u8; 4], src_rgb: [u8; 3], src_a: f64, mode: BlendMode) -> [u8; 4] {
    let sa = src_a.clamp(0.0, 1.0);
    if sa <= 0.0 {
        return dst;
    }
    let da = f64::from(dst[3]) / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return [0, 0, 0, 0];
    }
    let s = [
        f64::from(src_rgb[0]) / 255.0,
        f64::from(src_rgb[1]) / 255.0,
        f64::from(src_rgb[2]) / 255.0,
    ];
    let d = [
        f64::from(dst[0]) / 255.0,
        f64::from(dst[1]) / 255.0,
        f64::from(dst[2]) / 255.0,
    ];
    let b = blend_rgb(d, s, mode);
    let mut out = [0u8; 4];
    for i in 0..3 {
        let prem = (1.0 - da) * sa * s[i] + (1.0 - sa) * da * d[i] + sa * da * b[i];
        out[i] = ((prem / out_a).clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    out[3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
    out
}

fn blend_rgb(d: [f64; 3], s: [f64; 3], mode: BlendMode) -> [f64; 3] {
    match mode {
        BlendMode::Normal => s,
        BlendMode::Multiply => [d[0] * s[0], d[1] * s[1], d[2] * s[2]],
        BlendMode::Screen => [
            d[0] + s[0] - d[0] * s[0],
            d[1] + s[1] - d[1] * s[1],
            d[2] + s[2] - d[2] * s[2],
        ],
        BlendMode::Overlay => [
            hard_light(s[0], d[0]),
            hard_light(s[1], d[1]),
            hard_light(s[2], d[2]),
        ],
        BlendMode::Darken => [d[0].min(s[0]), d[1].min(s[1]), d[2].min(s[2])],
        BlendMode::Lighten => [d[0].max(s[0]), d[1].max(s[1]), d[2].max(s[2])],
        BlendMode::ColorDodge => [dodge(d[0], s[0]), dodge(d[1], s[1]), dodge(d[2], s[2])],
        BlendMode::ColorBurn => [burn(d[0], s[0]), burn(d[1], s[1]), burn(d[2], s[2])],
        BlendMode::HardLight => [
            hard_light(d[0], s[0]),
            hard_light(d[1], s[1]),
            hard_light(d[2], s[2]),
        ],
        BlendMode::SoftLight => [
            soft_light(d[0], s[0]),
            soft_light(d[1], s[1]),
            soft_light(d[2], s[2]),
        ],
        BlendMode::Difference => [
            (d[0] - s[0]).abs(),
            (d[1] - s[1]).abs(),
            (d[2] - s[2]).abs(),
        ],
        BlendMode::Exclusion => [
            d[0] + s[0] - 2.0 * d[0] * s[0],
            d[1] + s[1] - 2.0 * d[1] * s[1],
            d[2] + s[2] - 2.0 * d[2] * s[2],
        ],
        BlendMode::Hue => set_lum(set_sat(s, sat(d)), lum(d)),
        BlendMode::Saturation => set_lum(set_sat(d, sat(s)), lum(d)),
        BlendMode::Color => set_lum(s, lum(d)),
        BlendMode::Luminosity => set_lum(d, lum(s)),
    }
}

fn hard_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        b * (2.0 * s)
    } else {
        let s2 = 2.0 * s - 1.0;
        b + s2 - b * s2
    }
}

fn dodge(b: f64, s: f64) -> f64 {
    if s >= 1.0 {
        1.0
    } else if b <= 0.0 {
        0.0
    } else {
        (b / (1.0 - s)).min(1.0)
    }
}

fn burn(b: f64, s: f64) -> f64 {
    if s <= 0.0 {
        0.0
    } else if b >= 1.0 {
        1.0
    } else {
        1.0 - ((1.0 - b) / s).min(1.0)
    }
}

fn soft_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        b - (1.0 - 2.0 * s) * b * (1.0 - b)
    } else {
        let d = if b <= 0.25 {
            ((16.0 * b - 12.0) * b + 4.0) * b
        } else {
            b.sqrt()
        };
        b + (2.0 * s - 1.0) * (d - b)
    }
}

fn lum(c: [f64; 3]) -> f64 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn sat(c: [f64; 3]) -> f64 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_lum(mut rgb: [f64; 3], target_lum: f64) -> [f64; 3] {
    let delta = target_lum - lum(rgb);
    rgb = [rgb[0] + delta, rgb[1] + delta, rgb[2] + delta];
    let cur_lum = lum(rgb);
    let min_c = rgb[0].min(rgb[1]).min(rgb[2]);
    let max_c = rgb[0].max(rgb[1]).max(rgb[2]);
    if min_c < 0.0 {
        let div = (cur_lum - min_c).max(1e-12);
        for ch in &mut rgb {
            *ch = cur_lum + ((*ch - cur_lum) * cur_lum) / div;
        }
    }
    if max_c > 1.0 {
        let div = (max_c - cur_lum).max(1e-12);
        for ch in &mut rgb {
            *ch = cur_lum + ((*ch - cur_lum) * (1.0 - cur_lum)) / div;
        }
    }
    rgb
}

fn set_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let mut idx = [0usize, 1, 2];
    idx.sort_by(|&a, &b| c[a].total_cmp(&c[b]));
    let mut out = [0.0f64; 3];
    if c[idx[2]] > c[idx[0]] {
        out[idx[1]] = ((c[idx[1]] - c[idx[0]]) * s) / (c[idx[2]] - c[idx[0]]);
        out[idx[2]] = s;
    }
    out
}

fn apply_matrix(m: [f64; 6], x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// Bilinear RGBA sampler matching `src/raster.c::sample_rgba`.
pub fn sample_rgba_bilinear(src: &Bitmap, sx: f32, sy: f32) -> [u8; 4] {
    if src.width == 0 || src.height == 0 {
        return [0; 4];
    }
    let sx = sx.clamp(0.0, (src.width.saturating_sub(1)) as f32);
    let sy = sy.clamp(0.0, (src.height.saturating_sub(1)) as f32);
    let x0 = sx.floor() as u32;
    let y0 = sy.floor() as u32;
    let x1 = (x0 + 1).min(src.width - 1);
    let y1 = (y0 + 1).min(src.height - 1);
    let fx = sx - x0 as f32;
    let fy = sy - y0 as f32;
    let w = [
        (1.0 - fx) * (1.0 - fy),
        fx * (1.0 - fy),
        (1.0 - fx) * fy,
        fx * fy,
    ];
    let s = [
        src.pixel_rgba(x0, y0).unwrap_or([0; 4]),
        src.pixel_rgba(x1, y0).unwrap_or([0; 4]),
        src.pixel_rgba(x0, y1).unwrap_or([0; 4]),
        src.pixel_rgba(x1, y1).unwrap_or([0; 4]),
    ];
    let mut alpha = 0.0f32;
    let mut rgb = [0.0f32; 3];
    for k in 0..4 {
        let a = w[k] * f32::from(s[k][3]);
        alpha += a;
        rgb[0] += a * f32::from(s[k][0]);
        rgb[1] += a * f32::from(s[k][1]);
        rgb[2] += a * f32::from(s[k][2]);
    }
    if alpha <= 0.0 {
        return [0; 4];
    }
    [
        (rgb[0] / alpha).round().clamp(0.0, 255.0) as u8,
        (rgb[1] / alpha).round().clamp(0.0, 255.0) as u8,
        (rgb[2] / alpha).round().clamp(0.0, 255.0) as u8,
        alpha.round().clamp(0.0, 255.0) as u8,
    ]
}

fn validate_image_dims(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(Error::format("Image has zero dimension"));
    }
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(Error::limit("Image dimension exceeds 8192"));
    }
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(Error::limit(
            "Image exceeds 16 million pixels or 8192 dimensions",
        ));
    }
    Ok(())
}

fn detect_image_format(data: &[u8]) -> Result<ImageFormat> {
    if data.is_empty() {
        return Err(Error::argument("Empty image buffer"));
    }
    if data.len() > 32 * 1024 * 1024 {
        return Err(Error::limit("Encoded image exceeds 32 MiB"));
    }
    if is_avif(data) {
        return Ok(ImageFormat::Avif);
    }
    image::guess_format(data).map_err(|_| Error::format("Unrecognized or damaged image data"))
}

fn is_avif(data: &[u8]) -> bool {
    if data.len() < 12 || &data[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let header = if size == 1 {
        16usize
    } else if size == 0 {
        data.len()
    } else {
        8usize
    };
    let box_end = if size == 0 {
        data.len()
    } else {
        usize::try_from(size).unwrap_or(usize::MAX).min(data.len())
    };
    if data.len() < header || size == 1 && data.len() < 16 {
        return false;
    }
    let mut at = header;
    while at + 4 <= box_end {
        if matches!(&data[at..at + 4], b"avif" | b"avis") {
            return true;
        }
        at += 4;
    }
    false
}

fn heifer_options() -> heifer::Options {
    heifer::Options::new()
        .with_max_threads(1)
        .with_max_pixels(MAX_IMAGE_PIXELS)
        .with_max_memory_bytes(256 * 1024 * 1024)
}

fn map_heifer_error(err: heifer::Error) -> Error {
    match err {
        heifer::Error::Unsupported(message) => {
            Error::unsupported(format!("AVIF feature is unsupported: {message}"))
        }
        heifer::Error::Cancelled => Error::cancelled(),
        other => {
            let message = other.to_string();
            if message.contains("limit") || message.contains("too large") {
                Error::limit(format!("AVIF image exceeds a decoder limit: {message}"))
            } else {
                Error::format(format!("AVIF parse or decode failed: {message}"))
            }
        }
    }
}

fn avif_probe(data: &[u8]) -> Result<(u32, u32, usize)> {
    if let Some(sequence) = heifer::read_sequence(data).map_err(map_heifer_error)? {
        validate_image_dims(sequence.width, sequence.height)?;
        let pages = sequence.frames.len();
        if pages == 0 {
            return Err(Error::format("AVIF contains no frames"));
        }
        if pages > MAX_IMAGE_PAGES {
            return Err(Error::limit("AVIF frame count exceeds 4096"));
        }
        let frame_bytes = u64::from(sequence.width)
            .saturating_mul(u64::from(sequence.height))
            .saturating_mul(4);
        if frame_bytes.saturating_mul(pages as u64) > 256 * 1024 * 1024 {
            return Err(Error::limit(
                "AVIF expanded frames exceed the decode budget",
            ));
        }
        return Ok((sequence.width, sequence.height, pages));
    }
    let info = heifer::read_info(data).map_err(map_heifer_error)?;
    validate_image_dims(info.width, info.height)?;
    Ok((info.width, info.height, 1))
}

fn decode_avif_page(data: &[u8], page: usize, control: Option<&Control<'_>>) -> Result<Bitmap> {
    check_cancelled(control)?;
    let (_, _, pages) = avif_probe(data)?;
    if page >= pages {
        return Err(Error::limit("Image page index out of range"));
    }
    check_cancelled(control)?;
    let options = heifer_options();
    if pages == 1
        && heifer::read_sequence(data)
            .map_err(map_heifer_error)?
            .is_none()
    {
        let image = heifer::decode_rgba8(data, &options).map_err(map_heifer_error)?;
        validate_image_dims(image.width, image.height)?;
        return Bitmap::from_raw(image.width, image.height, image.width * 4, 4, image.data);
    }
    let image = heifer::decode_sequence_frame_with_options(data, page, &options)
        .map_err(map_heifer_error)?;
    let width = image.width;
    let height = image.height;
    validate_image_dims(width, height)?;
    check_cancelled(control)?;
    Bitmap::from_raw(width, height, width * 4, 4, image.to_rgba8())
}

/// Count pages/frames in an encoded image (`exr_image_page_count`).
pub fn image_page_count(data: &[u8]) -> Result<usize> {
    Ok(image_page_sizes(data)?.len())
}

/// Inspect one source-order page without expanding animated image data.
pub fn image_page_dimensions(data: &[u8], page: usize) -> Result<(u32, u32)> {
    image_page_sizes(data)?
        .get(page)
        .copied()
        .ok_or_else(|| Error::limit("Image page index out of range"))
}

/// Return `(width, height)` for every frame/page in one pass (bounded by
/// [`MAX_IMAGE_PAGES`]). Used by multi-page fixed-page readers such as CBZ.
pub fn image_page_sizes(data: &[u8]) -> Result<Vec<(u32, u32)>> {
    let fmt = detect_image_format(data)?;
    match fmt {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp => {
            let (w, h) = ImageReader::with_format(Cursor::new(data), fmt)
                .into_dimensions()
                .map_err(|e| Error::format(format!("Invalid image header: {e}")))?;
            validate_image_dims(w, h)?;
            Ok(vec![(w, h)])
        }
        ImageFormat::Gif => gif_structure_sizes(data),
        ImageFormat::WebP => {
            let decoder = image_webp::WebPDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid WebP: {e}")))?;
            let dims = decoder.dimensions();
            validate_image_dims(dims.0, dims.1)?;
            let count = if decoder.is_animated() {
                decoder.num_frames() as usize
            } else {
                1
            };
            if count == 0 {
                return Err(Error::format("WebP contains no frames"));
            }
            if count > MAX_IMAGE_PAGES {
                return Err(Error::limit("WebP frame count exceeds 4096"));
            }
            Ok(vec![dims; count])
        }
        ImageFormat::Tiff => {
            let mut dec = TiffDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid TIFF: {e}")))?;
            let mut sizes = Vec::new();
            loop {
                let dims = dec
                    .dimensions()
                    .map_err(|e| Error::format(format!("Invalid TIFF dimensions: {e}")))?;
                validate_image_dims(dims.0, dims.1)?;
                sizes.push(dims);
                if sizes.len() > MAX_IMAGE_PAGES {
                    return Err(Error::limit("TIFF page count exceeds 4096"));
                }
                if !dec.more_images() {
                    break;
                }
                dec.next_image()
                    .map_err(|e| Error::format(format!("Damaged TIFF page: {e}")))?;
            }
            Ok(sizes)
        }
        ImageFormat::Avif => {
            let (w, h, pages) = avif_probe(data)?;
            Ok(vec![(w, h); pages])
        }
        _ => Err(Error::unsupported(
            "Image codec is not enabled in this build",
        )),
    }
}

fn gif_structure_sizes(data: &[u8]) -> Result<Vec<(u32, u32)>> {
    if data.len() < 13 {
        return Err(Error::format("Truncated GIF frame directory"));
    }
    let width = u32::from(u16::from_le_bytes([data[6], data[7]]));
    let height = u32::from(u16::from_le_bytes([data[8], data[9]]));
    validate_image_dims(width, height)?;
    let mut at = 13usize;
    let packed = data[10];
    if packed & 0x80 != 0 {
        at = at
            .checked_add(3 * (2usize << usize::from(packed & 7)))
            .ok_or_else(|| Error::format("Truncated GIF frame directory"))?;
    }
    let mut frames = 0usize;
    while at < data.len() {
        let block = data[at];
        at += 1;
        if block == 0x3b {
            if frames == 0 {
                return Err(Error::format("GIF contains no frames"));
            }
            return Ok(vec![(width, height); frames]);
        }
        if block == 0x21 {
            if at >= data.len() {
                return Err(Error::format("Truncated GIF frame directory"));
            }
            at += 1;
        } else if block == 0x2c {
            if data.len() - at < 9 {
                return Err(Error::format("Truncated GIF frame directory"));
            }
            let field = |offset: usize| {
                u32::from(u16::from_le_bytes([
                    data[at + offset],
                    data[at + offset + 1],
                ]))
            };
            let (fw, fh) = (field(4), field(6));
            validate_image_dims(fw, fh)?;
            if field(0) + fw > width || field(2) + fh > height {
                return Err(Error::format("GIF frame outside logical screen"));
            }
            let packed = data[at + 8];
            at += 9;
            if packed & 0x80 != 0 {
                at = at
                    .checked_add(3 * (2usize << usize::from(packed & 7)))
                    .ok_or_else(|| Error::format("Truncated GIF frame directory"))?;
            }
            if at >= data.len() {
                return Err(Error::format("Truncated GIF frame directory"));
            }
            at += 1;
            frames += 1;
            if frames > MAX_IMAGE_PAGES {
                return Err(Error::limit("GIF exceeds 4096 frames"));
            }
        } else {
            return Err(Error::format("Invalid GIF block"));
        }
        loop {
            if at >= data.len() {
                return Err(Error::format("Truncated GIF frame directory"));
            }
            let n = usize::from(data[at]);
            at += 1;
            if n == 0 {
                break;
            }
            if n > data.len() - at {
                return Err(Error::format("Truncated GIF frame directory"));
            }
            at += n;
        }
    }
    Err(Error::format("Truncated GIF frame directory"))
}

/// Decode zero-based page/frame `page` as straight RGBA8 (`exr_image_decode_page`).
pub fn decode_image_page(data: &[u8], page: usize) -> Result<Bitmap> {
    let fmt = detect_image_format(data)?;
    match fmt {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp => {
            if page != 0 {
                return Err(Error::limit("Image page index out of range"));
            }
            let probe = ImageReader::with_format(Cursor::new(data), fmt);
            let (width, height) = probe
                .into_dimensions()
                .map_err(|e| Error::format(format!("Invalid image header: {e}")))?;
            validate_image_dims(width, height)?;
            if u64::from(width) * u64::from(height) * 4 >= 64 * 1024 * 1024 {
                return Err(Error::limit("Image decoding exceeds the working budget"));
            }
            let mut reader = ImageReader::with_format(Cursor::new(data), fmt);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(MAX_IMAGE_DIM);
            limits.max_image_height = Some(MAX_IMAGE_DIM);
            limits.max_alloc = Some(Limits::MAX_BITMAP_BYTES as u64);
            reader.limits(limits);
            let img = reader
                .decode()
                .map_err(|e| Error::format(format!("Image decode failed: {e}")))?;
            let (w, h) = (img.width(), img.height());
            validate_image_dims(w, h)?;
            let rgba = img.into_rgba8().into_raw();
            Bitmap::from_raw(w, h, w * 4, 4, rgba)
        }
        ImageFormat::Gif => {
            let sizes = gif_structure_sizes(data)?;
            if page >= sizes.len() {
                return Err(Error::limit("Image page index out of range"));
            }
            let frames = sizes.len() as u64;
            if frames > 1
                && let Some(&(width, height)) = sizes.first()
                && u64::from(width) * u64::from(height) * 4 > (96 * 1024 * 1024) / frames
            {
                return Err(Error::limit(
                    "GIF expanded frames exceed the 96 MiB decode budget",
                ));
            }
            let dec = GifDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid GIF: {e}")))?;
            let (w, h) = dec.dimensions();
            validate_image_dims(w, h)?;
            for (idx, frame) in dec.into_frames().enumerate() {
                if idx >= MAX_IMAGE_PAGES {
                    return Err(Error::limit("GIF frame count exceeds 4096"));
                }
                let f = frame.map_err(|e| Error::format(format!("Damaged GIF frame: {e}")))?;
                if idx == page {
                    let buf = f.into_buffer();
                    let (fw, fh) = buf.dimensions();
                    validate_image_dims(fw, fh)?;
                    return Bitmap::from_raw(fw, fh, fw * 4, 4, buf.into_raw());
                }
            }
            Err(Error::limit("Image page index out of range"))
        }
        ImageFormat::WebP => {
            let sizes = image_page_sizes(data)?;
            let &(w, h) = sizes
                .get(page)
                .ok_or_else(|| Error::limit("Image page index out of range"))?;
            if u64::from(w) * u64::from(h) * 4 * (page as u64 + 1) > 96 * 1024 * 1024 {
                return Err(Error::limit("WebP expanded frame budget exceeded"));
            }
            let dec = WebPDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid WebP: {e}")))?;
            if page == 0 && !dec.has_animation() {
                let mut reader = ImageReader::with_format(Cursor::new(data), fmt);
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(MAX_IMAGE_DIM);
                limits.max_image_height = Some(MAX_IMAGE_DIM);
                limits.max_alloc = Some(Limits::MAX_BITMAP_BYTES as u64);
                reader.limits(limits);
                let img = reader
                    .decode()
                    .map_err(|e| Error::format(format!("WebP decode failed: {e}")))?;
                return Bitmap::from_raw(w, h, w * 4, 4, img.into_rgba8().into_raw());
            }
            for (idx, frame) in dec.into_frames().enumerate() {
                if idx >= MAX_IMAGE_PAGES {
                    return Err(Error::limit("WebP frame count exceeds 4096"));
                }
                let f = frame.map_err(|e| Error::format(format!("Damaged WebP frame: {e}")))?;
                if idx == page {
                    let buf = f.into_buffer();
                    let (fw, fh) = buf.dimensions();
                    validate_image_dims(fw, fh)?;
                    return Bitmap::from_raw(fw, fh, fw * 4, 4, buf.into_raw());
                }
            }
            Err(Error::limit("Image page index out of range"))
        }
        ImageFormat::Tiff => {
            let mut dec = TiffDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid TIFF: {e}")))?;
            let mut idx = 0usize;
            loop {
                if idx == page {
                    let (w, h) = dec
                        .dimensions()
                        .map_err(|e| Error::format(format!("Invalid TIFF dimensions: {e}")))?;
                    validate_image_dims(w, h)?;
                    let colortype = dec
                        .colortype()
                        .map_err(|e| Error::format(format!("Invalid TIFF color type: {e}")))?;
                    let img_data = dec
                        .read_image()
                        .map_err(|e| Error::format(format!("TIFF decode failed: {e}")))?;
                    let rgba = tiff_to_rgba(w, h, colortype, img_data)?;
                    return Bitmap::from_raw(w, h, w * 4, 4, rgba);
                }
                if !dec.more_images() {
                    return Err(Error::limit("Image page index out of range"));
                }
                dec.next_image()
                    .map_err(|e| Error::format(format!("Damaged TIFF page: {e}")))?;
                idx += 1;
                if idx >= MAX_IMAGE_PAGES {
                    return Err(Error::limit("TIFF page count exceeds 4096"));
                }
            }
        }
        ImageFormat::Avif => decode_avif_page(data, page, None),
        _ => Err(Error::unsupported(
            "Image codec is not enabled in this build",
        )),
    }
}

/// Decode page/frame 0 of an encoded image as straight RGBA8 (`exr_image_decode`).
pub fn decode_image(data: &[u8]) -> Result<Bitmap> {
    decode_image_page(data, 0)
}

fn tiff_to_rgba(w: u32, h: u32, colortype: tiff::ColorType, data: TiffResult) -> Result<Vec<u8>> {
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| Error::limit("TIFF pixel count overflow"))?;
    let bytes: Vec<u8> = match data {
        TiffResult::U8(v) => v,
        TiffResult::U16(v) => v.into_iter().map(|x| (x >> 8) as u8).collect(),
        _ => return Err(Error::unsupported("Unsupported TIFF sample format")),
    };
    let mut out = Vec::with_capacity(pixels * 4);
    match colortype {
        tiff::ColorType::RGBA(8 | 16) if bytes.len() >= pixels * 4 => {
            out.extend_from_slice(&bytes[..pixels * 4]);
        }
        tiff::ColorType::RGB(8 | 16) if bytes.len() >= pixels * 3 => {
            for px in bytes[..pixels * 3].as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        tiff::ColorType::Gray(8 | 16) if bytes.len() >= pixels => {
            for &g in &bytes[..pixels] {
                out.extend_from_slice(&[g, g, g, 255]);
            }
        }
        tiff::ColorType::GrayA(8 | 16) if bytes.len() >= pixels * 2 => {
            for px in bytes[..pixels * 2].as_chunks::<2>().0 {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        _ => return Err(Error::format("Unsupported or truncated TIFF pixel layout")),
    }
    Ok(out)
}

#[cfg(test)]
mod blend_endpoints {
    use super::{burn, dodge};

    #[test]
    fn source_extremes_take_precedence() {
        assert!(dodge(0.0, 1.0) > 1.0 - f64::EPSILON);
        assert!(burn(1.0, 0.0).abs() < f64::EPSILON);
        assert!(dodge(0.0, 1.0 - f64::EPSILON).abs() < f64::EPSILON);
        assert!(burn(1.0, f64::EPSILON) > 1.0 - f64::EPSILON);
        assert!((dodge(0.25, 0.5) - 0.5).abs() < f64::EPSILON);
        assert!((burn(0.75, 0.5) - 0.5).abs() < f64::EPSILON);
    }
}
