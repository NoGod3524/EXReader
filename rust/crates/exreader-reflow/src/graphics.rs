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

#[derive(Clone)]
struct SavedState {
    blend: BlendMode,
    clip: Option<Vec<u8>>,
    soft_mask: Option<Vec<u8>>,
}

struct LayerScope {
    bitmap: Bitmap,
    initial: Option<Bitmap>,
    opacity: f64,
    blend: BlendMode,
    flags: u32,
    saved_depth: usize,
    saved_clip: Option<Vec<u8>>,
    saved_soft_mask: Option<Vec<u8>>,
    bytes: usize,
}

/// Immediate-mode CPU 2D drawing canvas (`exr_canvas`).
pub struct Canvas {
    bitmap: Bitmap,
    output_gray: bool,
    blend: BlendMode,
    clip: Option<Vec<u8>>,
    soft_mask: Option<Vec<u8>>,
    stack: Vec<SavedState>,
    layers: Vec<LayerScope>,
    layer_budget: usize,
    layer_bytes: usize,
    poisoned: Option<Error>,
}

impl Canvas {
    /// Create a new canvas initialized to `config.background`.
    pub fn create(config: &CanvasConfig) -> Result<Self> {
        let output_gray = match config.channels {
            0 | 4 => false,
            1 => true,
            _ => return Err(Error::argument("Canvas channels must be 0, 1, or 4")),
        };
        let mask_budget = if config.mask_budget == 0 {
            Limits::DEFAULT_LAYER_BUDGET
        } else {
            config.mask_budget
        };
        // Keep internal compositing in straight RGBA8 so blend modes stay accurate,
        // converting to Gray8 on take() if requested (matching EXReader's canvas spec).
        let bg = if output_gray {
            let [r, g, b, _] = config.background.to_be_bytes();
            let l = ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29 + 128) >> 8) as u8;
            u32::from_be_bytes([l, l, l, 255])
        } else {
            config.background
        };
        let bitmap = Bitmap::filled(config.width, config.height, PixelFormat::Rgba8, bg)?;
        Ok(Self {
            bitmap,
            output_gray,
            blend: BlendMode::Normal,
            clip: None,
            soft_mask: None,
            stack: Vec::new(),
            layers: Vec::new(),
            layer_budget: mask_budget,
            layer_bytes: 0,
            poisoned: None,
        })
    }

    fn ensure_healthy(&self) -> Result<()> {
        if let Some(err) = &self.poisoned {
            return Err(err.clone());
        }
        Ok(())
    }

    fn poison(&mut self, err: Error) -> Error {
        self.poisoned = Some(err.clone());
        err
    }

    fn target_mut(&mut self) -> &mut Bitmap {
        self.layers
            .last_mut()
            .map_or(&mut self.bitmap, |layer| &mut layer.bitmap)
    }

    /// Approximate resident memory usage including clip masks and active layers.
    pub fn memory_size(&self) -> usize {
        let mut total = self.bitmap.pixels.len();
        if let Some(c) = &self.clip {
            total += c.len();
        }
        if let Some(m) = &self.soft_mask {
            total += m.len();
        }
        for s in &self.stack {
            if let Some(c) = &s.clip {
                total += c.len();
            }
            if let Some(m) = &s.soft_mask {
                total += m.len();
            }
        }
        total + self.layer_bytes
    }

    /// Current canvas width in pixels.
    pub fn width(&self) -> u32 {
        self.bitmap.width
    }

    /// Current canvas height in pixels.
    pub fn height(&self) -> u32 {
        self.bitmap.height
    }

    /// Borrow the RGBA working bitmap.
    pub fn bitmap(&self) -> &Bitmap {
        &self.bitmap
    }

    /// Consume the canvas and return the final bitmap (RGBA8 or Gray8).
    pub fn take(self) -> Result<Bitmap> {
        if let Some(err) = self.poisoned {
            return Err(err);
        }
        if !self.layers.is_empty() {
            return Err(Error::argument("Unclosed transparency layer on canvas"));
        }
        if self.output_gray {
            self.bitmap.to_gray()
        } else {
            Ok(self.bitmap)
        }
    }

    /// Set the active RGB blend mode (`exr_canvas_blend`).
    pub fn set_blend(&mut self, mode: BlendMode) -> Result<()> {
        self.ensure_healthy()?;
        self.blend = mode;
        Ok(())
    }

    /// Set the aggregate layer/group buffer budget (`0` restores 64 MiB default).
    pub fn set_layer_budget(&mut self, bytes: usize) -> Result<()> {
        self.ensure_healthy()?;
        if !self.layers.is_empty() {
            return Err(Error::argument(
                "Cannot change layer budget inside active layer",
            ));
        }
        self.layer_budget = if bytes == 0 {
            Limits::DEFAULT_LAYER_BUDGET
        } else {
            bytes
        };
        Ok(())
    }

    /// Set or clear the page-space soft mask (1 byte per pixel, 255 = opaque).
    pub fn set_soft_mask(&mut self, mask: Option<Vec<u8>>) -> Result<()> {
        self.ensure_healthy()?;
        if let Some(ref m) = mask {
            let expected = (self.bitmap.width as usize) * (self.bitmap.height as usize);
            if m.len() != expected {
                return Err(Error::argument(
                    "Soft mask size does not match canvas dimensions",
                ));
            }
        }
        self.soft_mask = mask;
        Ok(())
    }

    /// Save graphics state (`exr_canvas_save`).
    pub fn save(&mut self) -> Result<()> {
        self.ensure_healthy()?;
        if self.stack.len() >= 128 {
            return Err(Error::limit("Canvas state stack limit exceeded"));
        }
        self.stack.push(SavedState {
            blend: self.blend,
            clip: self.clip.clone(),
            soft_mask: self.soft_mask.clone(),
        });
        Ok(())
    }

    /// Restore graphics state (`exr_canvas_restore`).
    pub fn restore(&mut self) -> Result<()> {
        self.ensure_healthy()?;
        let min_depth = self.layers.last().map_or(0, |l| l.saved_depth);
        if self.stack.len() <= min_depth {
            return Err(Error::argument("Canvas state stack underflow"));
        }
        let saved = self.stack.pop().unwrap();
        self.blend = saved.blend;
        self.clip = saved.clip;
        self.soft_mask = saved.soft_mask;
        Ok(())
    }

    /// Begin an isolated or knockout transparency group (`exr_canvas_begin_group`).
    pub fn begin_group(&mut self, opacity: f64, mode: BlendMode, flags: u32) -> Result<()> {
        self.ensure_healthy()?;
        if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
            return Err(Error::argument("Group opacity must be in [0, 1]"));
        }
        if (flags & !(GROUP_ISOLATED | GROUP_KNOCKOUT)) != 0 {
            return Err(Error::argument("Unsupported group flags"));
        }
        let isolated = (flags & GROUP_ISOLATED) != 0;
        let knockout = (flags & GROUP_KNOCKOUT) != 0;
        let px_bytes = self.bitmap.pixels.len();
        let needed = if knockout { px_bytes * 2 } else { px_bytes };
        if needed > self.layer_budget.saturating_sub(self.layer_bytes) {
            return Err(Error::limit("Canvas layer byte budget exceeded"));
        }
        let parent_buf = self
            .layers
            .last()
            .map_or(&self.bitmap, |l| &l.bitmap)
            .clone();
        let buf = if isolated {
            Bitmap::new(self.bitmap.width, self.bitmap.height, PixelFormat::Rgba8)?
        } else {
            parent_buf.clone()
        };
        let initial = knockout.then_some(parent_buf);
        self.layer_bytes += needed;
        self.layers.push(LayerScope {
            bitmap: buf,
            initial,
            opacity,
            blend: mode,
            flags,
            saved_depth: self.stack.len(),
            saved_clip: self.clip.take(),
            saved_soft_mask: self.soft_mask.take(),
            bytes: needed,
        });
        Ok(())
    }

    /// Begin an isolated normal/blended layer (`exr_canvas_begin_layer`).
    pub fn begin_layer(&mut self, opacity: f64, mode: BlendMode) -> Result<()> {
        self.begin_group(opacity, mode, GROUP_ISOLATED)
    }

    /// Close the top layer, compositing it onto its parent if `commit` is true (`exr_canvas_end_layer`).
    pub fn end_layer(&mut self, commit: bool) -> Result<()> {
        self.ensure_healthy()?;
        let Some(scope) = self.layers.pop() else {
            return Err(Error::argument("No active layer to end"));
        };
        self.layer_bytes = self.layer_bytes.saturating_sub(scope.bytes);
        self.stack.truncate(scope.saved_depth);
        self.clip = scope.saved_clip;
        self.soft_mask = scope.saved_soft_mask;
        if !commit || scope.opacity <= 0.0 {
            return Ok(());
        }
        let width = self.bitmap.width as usize;
        let height = self.bitmap.height as usize;
        let clip = self.clip.clone();
        let smask = self.soft_mask.clone();
        let dst = self.target_mut();
        for y in 0..height {
            let row = y * dst.stride as usize;
            let srow = y * scope.bitmap.stride as usize;
            for x in 0..width {
                let pi = y * width + x;
                let mask_a = clip.as_ref().map_or(255u8, |c| c[pi]);
                if mask_a == 0 {
                    continue;
                }
                let soft_a = smask.as_ref().map_or(255u8, |m| m[pi]);
                if soft_a == 0 {
                    continue;
                }
                let sp = &scope.bitmap.pixels[srow + x * 4..srow + x * 4 + 4];
                if sp[3] == 0 {
                    continue;
                }
                let eff_a = (f64::from(sp[3]) / 255.0)
                    * scope.opacity
                    * (f64::from(mask_a) / 255.0)
                    * (f64::from(soft_a) / 255.0);
                let out = &mut dst.pixels[row + x * 4..row + x * 4 + 4];
                let d_rgba = if (scope.flags & GROUP_KNOCKOUT) != 0
                    && let Some(ref init) = scope.initial
                {
                    let ip = &init.pixels[row + x * 4..row + x * 4 + 4];
                    [ip[0], ip[1], ip[2], ip[3]]
                } else {
                    [out[0], out[1], out[2], out[3]]
                };
                let blended = composite_pixel(d_rgba, [sp[0], sp[1], sp[2]], eff_a, scope.blend);
                out.copy_from_slice(&blended);
            }
        }
        Ok(())
    }

    /// Fill an axis-aligned rectangle directly in straight `0xRRGGBBAA` respecting clip/soft mask/blend.
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32) -> Result<()> {
        self.ensure_healthy()?;
        let [sr, sg, sb, sa] = color.to_be_bytes();
        if sa == 0 || w <= 0.0 || h <= 0.0 {
            return Ok(());
        }
        let width = self.bitmap.width;
        let height = self.bitmap.height;
        let left = x.floor().max(0.0) as u32;
        let top = y.floor().max(0.0) as u32;
        let right = (x + w).ceil().min(width as f32).max(0.0) as u32;
        let bottom = (y + h).ceil().min(height as f32).max(0.0) as u32;
        if left >= right || top >= bottom {
            return Ok(());
        }
        let blend = self.blend;
        let clip = self.clip.clone();
        let soft_mask = self.soft_mask.clone();
        let dst = self.target_mut();
        for yy in top..bottom {
            let row = yy as usize * dst.stride as usize;
            let base_i = yy as usize * width as usize;
            for xx in left..right {
                let pi = base_i + xx as usize;
                let ca = clip.as_ref().map_or(255u8, |c| c[pi]);
                let ma = soft_mask.as_ref().map_or(255u8, |m| m[pi]);
                let cov = (u32::from(sa) * u32::from(ca) * u32::from(ma) + 32_512) / 65_025;
                if cov == 0 {
                    continue;
                }
                let out = &mut dst.pixels[row + xx as usize * 4..row + xx as usize * 4 + 4];
                let res = composite_pixel(
                    [out[0], out[1], out[2], out[3]],
                    [sr, sg, sb],
                    f64::from(cov) / 255.0,
                    blend,
                );
                out.copy_from_slice(&res);
            }
        }
        Ok(())
    }

    /// Blend an 8-bit alpha coverage buffer (e.g. a rasterized glyph) at `(dx, dy)`.
    #[allow(clippy::too_many_arguments, clippy::cast_possible_wrap)]
    pub fn blend_alpha_mask(
        &mut self,
        dx: i32,
        dy: i32,
        mw: u32,
        mh: u32,
        alpha: &[u8],
        color: u32,
        clip_rect: Option<[f32; 4]>,
    ) -> Result<()> {
        self.ensure_healthy()?;
        let [sr, sg, sb, sa] = color.to_be_bytes();
        if sa == 0 || mw == 0 || mh == 0 || alpha.len() < (mw as usize) * (mh as usize) {
            return Ok(());
        }
        let cw = self.bitmap.width as i32;
        let ch = self.bitmap.height as i32;
        let (cl, ct, cr, cb) = match clip_rect {
            Some([l, t, r, b]) => (
                l.ceil().max(0.0) as i32,
                t.ceil().max(0.0) as i32,
                r.ceil().min(cw as f32).max(0.0) as i32,
                b.ceil().min(ch as f32).max(0.0) as i32,
            ),
            None => (0, 0, cw, ch),
        };
        let x0 = dx.max(cl).max(0);
        let y0 = dy.max(ct).max(0);
        let x1 = dx.saturating_add(mw as i32).min(cr).min(cw);
        let y1 = dy.saturating_add(mh as i32).min(cb).min(ch);
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        let blend = self.blend;
        let clip = self.clip.clone();
        let soft_mask = self.soft_mask.clone();
        let stride = self.bitmap.width as usize;
        let dst = self.target_mut();
        for yy in y0..y1 {
            let sy = (yy - dy) as usize;
            let drow = yy as usize * dst.stride as usize;
            let mrow = sy * mw as usize;
            for xx in x0..x1 {
                let sx = (xx - dx) as usize;
                let ga = alpha[mrow + sx];
                if ga == 0 {
                    continue;
                }
                let pi = yy as usize * stride + xx as usize;
                let ca = clip.as_ref().map_or(255u8, |c| c[pi]);
                let ma = soft_mask.as_ref().map_or(255u8, |m| m[pi]);
                let a = (f64::from(ga) / 255.0)
                    * (f64::from(sa) / 255.0)
                    * (f64::from(ca) / 255.0)
                    * (f64::from(ma) / 255.0);
                if a <= 0.0 {
                    continue;
                }
                let out = &mut dst.pixels[drow + xx as usize * 4..drow + xx as usize * 4 + 4];
                let res = composite_pixel([out[0], out[1], out[2], out[3]], [sr, sg, sb], a, blend);
                out.copy_from_slice(&res);
            }
        }
        Ok(())
    }

    /// Composite a straight-RGBA source image directly into destination rect `(x, y, w, h)`
    /// using bilinear sampling (`exr_canvas_image` / `src/raster.c`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_rect(
        &mut self,
        src: &Bitmap,
        dst_x: f32,
        dst_y: f32,
        dst_w: f32,
        dst_h: f32,
        opacity: f64,
        interpolate: bool,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.ensure_healthy()?;
        if dst_w <= 0.0 || dst_h <= 0.0 || opacity <= 0.0 || src.width == 0 || src.height == 0 {
            return Ok(());
        }
        let cw = self.bitmap.width;
        let ch = self.bitmap.height;
        let left = dst_x.ceil().max(0.0) as u32;
        let top = dst_y.ceil().max(0.0) as u32;
        let right = (dst_x + dst_w).ceil().min(cw as f32).max(0.0) as u32;
        let bottom = (dst_y + dst_h).ceil().min(ch as f32).max(0.0) as u32;
        if left >= right || top >= bottom {
            return Ok(());
        }
        let blend = self.blend;
        let clip = self.clip.clone();
        let soft_mask = self.soft_mask.clone();
        let dst = self.target_mut();
        for yy in top..bottom {
            if yy.trailing_zeros() >= 6 {
                check_cancelled(control)?;
            }
            let sy = ((yy as f32 + 0.5 - dst_y) / dst_h * src.height as f32 - 0.5)
                .clamp(0.0, (src.height.saturating_sub(1)) as f32);
            let drow = yy as usize * dst.stride as usize;
            let base_i = yy as usize * cw as usize;
            for xx in left..right {
                let sx = ((xx as f32 + 0.5 - dst_x) / dst_w * src.width as f32 - 0.5)
                    .clamp(0.0, (src.width.saturating_sub(1)) as f32);
                let sp = if interpolate {
                    sample_rgba_bilinear(src, sx, sy)
                } else {
                    src.pixel_rgba(sx.round() as u32, sy.round() as u32)
                        .unwrap_or([0; 4])
                };
                if sp[3] == 0 {
                    continue;
                }
                let pi = base_i + xx as usize;
                let ca = clip.as_ref().map_or(255u8, |c| c[pi]);
                let ma = soft_mask.as_ref().map_or(255u8, |m| m[pi]);
                let eff_a = (f64::from(sp[3]) / 255.0)
                    * opacity.clamp(0.0, 1.0)
                    * (f64::from(ca) / 255.0)
                    * (f64::from(ma) / 255.0);
                let out = &mut dst.pixels[drow + xx as usize * 4..drow + xx as usize * 4 + 4];
                let res = composite_pixel(
                    [out[0], out[1], out[2], out[3]],
                    [sp[0], sp[1], sp[2]],
                    eff_a,
                    blend,
                );
                out.copy_from_slice(&res);
            }
        }
        Ok(())
    }

    /// Intersect the current clip mask with a vector path (`exr_canvas_clip`).
    pub fn clip_path(
        &mut self,
        segments: &[PathSegment],
        matrix: [f64; 6],
        rule: FillRule,
    ) -> Result<()> {
        self.ensure_healthy()?;
        let edges = flatten_path(segments, matrix)?;
        let w = self.bitmap.width;
        let h = self.bitmap.height;
        let cov = rasterize_fill_coverage(w, h, &edges, rule);
        if let Some(existing) = &mut self.clip {
            for (dst, src) in existing.iter_mut().zip(cov.iter()) {
                *dst = ((u32::from(*dst) * u32::from(*src) + 127) / 255) as u8;
            }
        } else {
            self.clip = Some(cov);
        }
        Ok(())
    }

    /// Draw a filled and/or stroked vector path (`exr_canvas_path`).
    pub fn draw_path(
        &mut self,
        segments: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
    ) -> Result<()> {
        self.ensure_healthy()?;
        if let Err(err) = self.draw_path_inner(segments, matrix, style) {
            return Err(self.poison(err));
        }
        Ok(())
    }

    fn draw_path_inner(
        &mut self,
        segments: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
    ) -> Result<()> {
        let width = self.bitmap.width;
        let height = self.bitmap.height;
        let fill_cov = if (style.flags & DRAW_FILL) != 0 && (style.fill & 0xff) != 0 {
            let edges = flatten_path(segments, matrix)?;
            Some(rasterize_fill_coverage(width, height, &edges, style.rule))
        } else {
            None
        };
        let stroke_cov = if (style.flags & DRAW_STROKE) != 0 && (style.stroke & 0xff) != 0 {
            if !style.line.width.is_finite() || style.line.width < 0.0 {
                return Err(Error::argument("Invalid stroke width"));
            }
            if style.line.width > 0.0 {
                let s_mat = style.stroke_matrix.unwrap_or(matrix);
                let scale = f64::midpoint(
                    (s_mat[0] * s_mat[0] + s_mat[1] * s_mat[1]).sqrt(),
                    (s_mat[2] * s_mat[2] + s_mat[3] * s_mat[3]).sqrt(),
                );
                let px_width = (style.line.width * scale.max(0.01)).max(0.5);
                let poly = flatten_polylines(segments, matrix)?;
                Some(rasterize_stroke_coverage(
                    width,
                    height,
                    &poly,
                    px_width,
                    &style.dashes,
                    style.dash_phase,
                    style.line.cap,
                ))
            } else {
                None
            }
        } else {
            None
        };
        let [fr, fg, fb, fa] = style.fill.to_be_bytes();
        let [sr, sg, sb, sa] = style.stroke.to_be_bytes();
        let blend = self.blend;
        let clip = self.clip.clone();
        let soft_mask = self.soft_mask.clone();
        let dst = self.target_mut();
        for y in 0..height as usize {
            let row = y * dst.stride as usize;
            let base = y * width as usize;
            for x in 0..width as usize {
                let pi = base + x;
                let ca = clip.as_ref().map_or(255u8, |c| c[pi]);
                let ma = soft_mask.as_ref().map_or(255u8, |m| m[pi]);
                let m = (f64::from(ca) / 255.0) * (f64::from(ma) / 255.0);
                if m <= 0.0 {
                    continue;
                }
                let fcov = fill_cov.as_ref().map_or(0.0, |c| f64::from(c[pi]) / 255.0);
                let scov = stroke_cov
                    .as_ref()
                    .map_or(0.0, |c| f64::from(c[pi]) / 255.0);
                if fcov <= 0.0 && scov <= 0.0 {
                    continue;
                }
                let out = &mut dst.pixels[row + x * 4..row + x * 4 + 4];
                let mut cur = [out[0], out[1], out[2], out[3]];
                if fcov > 0.0 && scov > 0.0 {
                    // Combined fill+stroke acts as one knockout element: stroke replaces fill inside its coverage.
                    let remain_f = fcov * (1.0 - scov);
                    if remain_f > 0.0 {
                        cur = composite_pixel(
                            cur,
                            [fr, fg, fb],
                            remain_f * (f64::from(fa) / 255.0) * m,
                            blend,
                        );
                    }
                    cur = composite_pixel(
                        cur,
                        [sr, sg, sb],
                        scov * (f64::from(sa) / 255.0) * m,
                        blend,
                    );
                } else if fcov > 0.0 {
                    cur = composite_pixel(
                        cur,
                        [fr, fg, fb],
                        fcov * (f64::from(fa) / 255.0) * m,
                        blend,
                    );
                } else {
                    cur = composite_pixel(
                        cur,
                        [sr, sg, sb],
                        scov * (f64::from(sa) / 255.0) * m,
                        blend,
                    );
                }
                out.copy_from_slice(&cur);
            }
        }
        Ok(())
    }

    /// Composite an [`ImageLayer`] through an affine matrix `[a, b, c, d, e, f]` (`exr_canvas_image`).
    pub fn draw_image(&mut self, layer: &ImageLayer, matrix: [f64; 6], alpha: f64) -> Result<()> {
        self.ensure_healthy()?;
        if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err(Error::argument("Image alpha must be in [0, 1]"));
        }
        let det = matrix[0] * matrix[3] - matrix[1] * matrix[2];
        if det.abs() < 1e-12 || !det.is_finite() {
            return Ok(());
        }
        let inv = [
            matrix[3] / det,
            -matrix[1] / det,
            -matrix[2] / det,
            matrix[0] / det,
        ];
        let src = layer.bitmap.validate().map(|_| &layer.bitmap)?;
        let sw = f64::from(src.width);
        let sh = f64::from(src.height);
        let corners = [
            apply_matrix(matrix, 0.0, 0.0),
            apply_matrix(matrix, sw, 0.0),
            apply_matrix(matrix, 0.0, sh),
            apply_matrix(matrix, sw, sh),
        ];
        let min_x = corners
            .iter()
            .map(|c| c.0)
            .fold(f64::INFINITY, f64::min)
            .floor()
            .max(0.0) as u32;
        let max_x = corners
            .iter()
            .map(|c| c.0)
            .fold(f64::NEG_INFINITY, f64::max)
            .ceil()
            .min(f64::from(self.bitmap.width))
            .max(0.0) as u32;
        let min_y = corners
            .iter()
            .map(|c| c.1)
            .fold(f64::INFINITY, f64::min)
            .floor()
            .max(0.0) as u32;
        let max_y = corners
            .iter()
            .map(|c| c.1)
            .fold(f64::NEG_INFINITY, f64::max)
            .ceil()
            .min(f64::from(self.bitmap.height))
            .max(0.0) as u32;
        let blend = self.blend;
        let clip = self.clip.clone();
        let soft_mask = self.soft_mask.clone();
        let cw = self.bitmap.width as usize;
        let dst = self.target_mut();
        for y in min_y..max_y {
            let drow = y as usize * dst.stride as usize;
            let base = y as usize * cw;
            for x in min_x..max_x {
                let dx = f64::from(x) + 0.5 - matrix[4];
                let dy = f64::from(y) + 0.5 - matrix[5];
                let sx = inv[0] * dx + inv[2] * dy;
                let sy = inv[1] * dx + inv[3] * dy;
                if sx < 0.0 || sy < 0.0 || sx >= sw || sy >= sh {
                    continue;
                }
                let mut sp = if layer.interpolate {
                    sample_rgba_bilinear(src, (sx - 0.5) as f32, (sy - 0.5) as f32)
                } else {
                    src.pixel_rgba(sx as u32, sy as u32).unwrap_or([0; 4])
                };
                let mut sa = f64::from(sp[3]) / 255.0;
                if let Some(mask) = &layer.mask {
                    let msx = (sx / sw) * f64::from(mask.bitmap.width);
                    let msy = (sy / sh) * f64::from(mask.bitmap.height);
                    let mp = mask
                        .bitmap
                        .pixel_rgba(msx as u32, msy as u32)
                        .unwrap_or([0; 4]);
                    let mval = if layer.mask_mode == MASK_GRAY {
                        let luma = (u32::from(mp[0]) * 77
                            + u32::from(mp[1]) * 150
                            + u32::from(mp[2]) * 29
                            + 128)
                            >> 8;
                        (f64::from(luma) / 255.0) * (f64::from(mp[3]) / 255.0)
                    } else {
                        f64::from(mp[3]) / 255.0
                    };
                    sa *= mval;
                }
                if let Some(matte) = layer.matte
                    && sa > 1e-6
                {
                    for c in 0..3 {
                        let v = (f64::from(sp[c]) / 255.0 - matte[c] * (1.0 - sa)) / sa;
                        sp[c] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                }
                let pi = base + x as usize;
                let ca = clip.as_ref().map_or(255u8, |c| c[pi]);
                let ma = soft_mask.as_ref().map_or(255u8, |m| m[pi]);
                let eff_a = sa * alpha * (f64::from(ca) / 255.0) * (f64::from(ma) / 255.0);
                if eff_a <= 0.0 {
                    continue;
                }
                let out = &mut dst.pixels[drow + x as usize * 4..drow + x as usize * 4 + 4];
                let res = composite_pixel(
                    [out[0], out[1], out[2], out[3]],
                    [sp[0], sp[1], sp[2]],
                    eff_a,
                    blend,
                );
                out.copy_from_slice(&res);
            }
        }
        Ok(())
    }
}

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
    if b == 0.0 {
        0.0
    } else if s >= 1.0 {
        1.0
    } else {
        (b / (1.0 - s)).min(1.0)
    }
}

fn burn(b: f64, s: f64) -> f64 {
    if b >= 1.0 {
        1.0
    } else if s == 0.0 {
        0.0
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

type Point2 = (f64, f64);
type Edge = (Point2, Point2);
type Polyline = (Vec<Point2>, bool);

fn flatten_polylines(segments: &[PathSegment], matrix: [f64; 6]) -> Result<Vec<Polyline>> {
    let mut out = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    for seg in segments {
        for p in &seg.points {
            if !p.x.is_finite() || !p.y.is_finite() {
                return Err(Error::argument("Non-finite path coordinate"));
            }
        }
        match seg.verb {
            PathVerb::Move => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), false));
                }
                cur.push(apply_matrix(matrix, seg.points[0].x, seg.points[0].y));
            }
            PathVerb::Line => {
                cur.push(apply_matrix(matrix, seg.points[0].x, seg.points[0].y));
            }
            PathVerb::Quad => {
                let p0 = cur.last().copied().unwrap_or((0.0, 0.0));
                let p1 = apply_matrix(matrix, seg.points[0].x, seg.points[0].y);
                let p2 = apply_matrix(matrix, seg.points[1].x, seg.points[1].y);
                for i in 1..=16 {
                    let t = f64::from(i) / 16.0;
                    let mt = 1.0 - t;
                    cur.push((
                        mt * mt * p0.0 + 2.0 * mt * t * p1.0 + t * t * p2.0,
                        mt * mt * p0.1 + 2.0 * mt * t * p1.1 + t * t * p2.1,
                    ));
                }
            }
            PathVerb::Cubic => {
                let p0 = cur.last().copied().unwrap_or((0.0, 0.0));
                let p1 = apply_matrix(matrix, seg.points[0].x, seg.points[0].y);
                let p2 = apply_matrix(matrix, seg.points[1].x, seg.points[1].y);
                let p3 = apply_matrix(matrix, seg.points[2].x, seg.points[2].y);
                for i in 1..=24 {
                    let t = f64::from(i) / 24.0;
                    let mt = 1.0 - t;
                    cur.push((
                        mt * mt * mt * p0.0
                            + 3.0 * mt * mt * t * p1.0
                            + 3.0 * mt * t * t * p2.0
                            + t * t * t * p3.0,
                        mt * mt * mt * p0.1
                            + 3.0 * mt * mt * t * p1.1
                            + 3.0 * mt * t * t * p2.1
                            + t * t * t * p3.1,
                    ));
                }
            }
            PathVerb::Close => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), true));
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push((cur, false));
    }
    Ok(out)
}

fn flatten_path(segments: &[PathSegment], matrix: [f64; 6]) -> Result<Vec<Edge>> {
    let polys = flatten_polylines(segments, matrix)?;
    let mut edges = Vec::new();
    for (pts, _) in polys {
        if pts.len() < 2 {
            continue;
        }
        for w in pts.windows(2) {
            edges.push((w[0], w[1]));
        }
        if pts[pts.len() - 1] != pts[0] {
            edges.push((pts[pts.len() - 1], pts[0]));
        }
    }
    Ok(edges)
}

fn rasterize_fill_coverage(width: u32, height: u32, edges: &[Edge], rule: FillRule) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut cov = vec![0u8; w * h];
    let mut crossings: Vec<(f64, i32)> = Vec::new();
    // 4x vertical supersampling per pixel row for clean anti-aliased edges.
    for y in 0..h {
        let mut accum = vec![0u16; w];
        for sy in 0..4 {
            let yf = y as f64 + (f64::from(sy) + 0.5) / 4.0;
            crossings.clear();
            for &((x0, y0), (x1, y1)) in edges {
                if (y0 <= yf && y1 > yf) || (y1 <= yf && y0 > yf) {
                    let t = (yf - y0) / (y1 - y0);
                    let x = x0 + t * (x1 - x0);
                    let dir = if y1 > y0 { 1 } else { -1 };
                    crossings.push((x, dir));
                }
            }
            if crossings.is_empty() {
                continue;
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut wind = 0i32;
            for pair in crossings.windows(2) {
                wind += pair[0].1;
                let inside = match rule {
                    FillRule::NonZero => wind != 0,
                    FillRule::EvenOdd => (wind & 1) != 0,
                };
                if inside {
                    let xs = pair[0].0.max(0.0);
                    let xe = pair[1].0.min(f64::from(width));
                    if xe > xs {
                        let start = xs.floor() as usize;
                        let end = xe.ceil() as usize;
                        for (xx, acc) in accum.iter_mut().enumerate().take(end.min(w)).skip(start) {
                            let overlap = ((xx + 1) as f64).min(xe) - (xx as f64).max(xs);
                            if overlap > 0.0 {
                                *acc = acc.saturating_add((overlap * 63.75).round() as u16);
                            }
                        }
                    }
                }
            }
        }
        let dst = &mut cov[y * w..(y + 1) * w];
        for (d, a) in dst.iter_mut().zip(accum.iter()) {
            *d = (*a).min(255) as u8;
        }
    }
    cov
}

fn rasterize_stroke_coverage(
    width: u32,
    height: u32,
    polys: &[(Vec<(f64, f64)>, bool)],
    px_width: f64,
    dashes: &[f64],
    dash_phase: f64,
    cap: LineCap,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let half = px_width * 0.5;
    let mut segs: Vec<((f64, f64), (f64, f64))> = Vec::new();
    let valid_dash = !dashes.is_empty()
        && dashes.iter().all(|&d| d.is_finite() && d >= 0.0)
        && dashes.iter().sum::<f64>() > 0.0;
    for (pts, closed) in polys {
        if pts.len() < 2 {
            continue;
        }
        let mut raw_segs = Vec::with_capacity(pts.len());
        for pair in pts.windows(2) {
            raw_segs.push((pair[0], pair[1]));
        }
        if *closed && pts[pts.len() - 1] != pts[0] {
            raw_segs.push((pts[pts.len() - 1], pts[0]));
        }
        if valid_dash {
            let pat_len: f64 = dashes.iter().sum::<f64>()
                * if dashes.len().is_multiple_of(2) {
                    1.0
                } else {
                    2.0
                };
            let mut pos = dash_phase.rem_euclid(pat_len);
            let mut idx = 0usize;
            while pos >= dashes[idx % dashes.len()] {
                pos -= dashes[idx % dashes.len()];
                idx += 1;
            }
            let mut on = idx.is_multiple_of(2);
            let mut rem = dashes[idx % dashes.len()] - pos;
            for (mut a, b) in raw_segs {
                let mut dx = b.0 - a.0;
                let mut dy = b.1 - a.1;
                let mut len = (dx * dx + dy * dy).sqrt();
                while len > 1e-9 {
                    let step = len.min(rem);
                    let nx = a.0 + dx * (step / len);
                    let ny = a.1 + dy * (step / len);
                    if on {
                        segs.push((a, (nx, ny)));
                    }
                    a = (nx, ny);
                    dx = b.0 - a.0;
                    dy = b.1 - a.1;
                    len = (dx * dx + dy * dy).sqrt();
                    rem -= step;
                    if rem <= 1e-9 {
                        idx += 1;
                        on = !on;
                        rem = dashes[idx % dashes.len()];
                    }
                }
            }
        } else {
            segs.extend(raw_segs);
        }
    }
    let mut cov = vec![0u8; w * h];
    for &(a, b) in &segs {
        let pad = half + 1.5;
        let x0 = a.0.min(b.0).sub_clamp(pad, 0.0) as usize;
        let x1 = (a.0.max(b.0) + pad).ceil().min(w as f64).max(0.0) as usize;
        let y0 = a.1.min(b.1).sub_clamp(pad, 0.0) as usize;
        let y1 = (a.1.max(b.1) + pad).ceil().min(h as f64).max(0.0) as usize;
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let len2 = dx * dx + dy * dy;
        for y in y0..y1 {
            let py = y as f64 + 0.5;
            for x in x0..x1 {
                let px = x as f64 + 0.5;
                let dist = if len2 <= 1e-12 {
                    ((px - a.0).powi(2) + (py - a.1).powi(2)).sqrt()
                } else {
                    let t_raw = ((px - a.0) * dx + (py - a.1) * dy) / len2;
                    let t = match cap {
                        LineCap::Square => {
                            let ext = half / len2.sqrt();
                            t_raw.clamp(-ext, 1.0 + ext)
                        }
                        LineCap::Round | LineCap::Butt => t_raw.clamp(0.0, 1.0),
                    };
                    if cap == LineCap::Butt && !(0.0..=1.0).contains(&t_raw) {
                        half + 2.0
                    } else {
                        let qx = a.0 + t * dx;
                        let qy = a.1 + t * dy;
                        ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
                    }
                };
                let alpha = (half + 0.5 - dist).clamp(0.0, 1.0);
                let byte = (alpha * 255.0).round() as u8;
                let idx = y * w + x;
                if byte > cov[idx] {
                    cov[idx] = byte;
                }
            }
        }
    }
    cov
}

trait SubClamp {
    fn sub_clamp(self, delta: f64, lo: f64) -> f64;
}
impl SubClamp for f64 {
    fn sub_clamp(self, delta: f64, lo: f64) -> f64 {
        (self - delta).floor().max(lo)
    }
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
        return Err(Error::limit("Image exceeds 16 million pixel limit"));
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
        return Err(Error::argument("Image page index out of range"));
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
    let fmt = detect_image_format(data)?;
    let count = match fmt {
        ImageFormat::Gif => {
            let dec = GifDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid GIF: {e}")))?;
            let (w, h) = dec.dimensions();
            validate_image_dims(w, h)?;
            let mut n = 0usize;
            for frame in dec.into_frames() {
                let _ = frame.map_err(|e| Error::format(format!("Damaged GIF frame: {e}")))?;
                n += 1;
                if n > MAX_IMAGE_PAGES {
                    return Err(Error::limit("Image frame count exceeds 4096"));
                }
            }
            n
        }
        ImageFormat::WebP => {
            let dec = WebPDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid WebP: {e}")))?;
            let (w, h) = dec.dimensions();
            validate_image_dims(w, h)?;
            if dec.has_animation() {
                let mut n = 0usize;
                for frame in dec.into_frames() {
                    let _ = frame.map_err(|e| Error::format(format!("Damaged WebP frame: {e}")))?;
                    n += 1;
                    if n > MAX_IMAGE_PAGES {
                        return Err(Error::limit("Image frame count exceeds 4096"));
                    }
                }
                n
            } else {
                1
            }
        }
        ImageFormat::Tiff => {
            let mut dec = TiffDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid TIFF: {e}")))?;
            let (w, h) = dec
                .dimensions()
                .map_err(|e| Error::format(format!("Invalid TIFF dimensions: {e}")))?;
            validate_image_dims(w, h)?;
            let mut n = 1usize;
            while dec.more_images() {
                dec.next_image()
                    .map_err(|e| Error::format(format!("Damaged TIFF page: {e}")))?;
                n += 1;
                if n > MAX_IMAGE_PAGES {
                    return Err(Error::limit("TIFF page count exceeds 4096"));
                }
            }
            n
        }
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp => {
            let reader = ImageReader::with_format(Cursor::new(data), fmt);
            let (w, h) = reader
                .into_dimensions()
                .map_err(|e| Error::format(format!("Invalid image header: {e}")))?;
            validate_image_dims(w, h)?;
            1
        }
        ImageFormat::Avif => avif_probe(data)?.2,
        _ => {
            return Err(Error::unsupported(
                "Image codec is not enabled in this build",
            ));
        }
    };
    if count == 0 {
        return Err(Error::format("Image contains no frames"));
    }
    Ok(count)
}

/// Inspect `(width, height)` of zero-based page/frame `page` (`exr_image_page_dimensions`).
pub fn image_page_dimensions(data: &[u8], page: usize) -> Result<(u32, u32)> {
    let fmt = detect_image_format(data)?;
    match fmt {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp => {
            if page != 0 {
                return Err(Error::argument("Image page index out of range"));
            }
            let (w, h) = ImageReader::with_format(Cursor::new(data), fmt)
                .into_dimensions()
                .map_err(|e| Error::format(format!("Invalid image header: {e}")))?;
            validate_image_dims(w, h)?;
            Ok((w, h))
        }
        ImageFormat::Gif => {
            let dec = GifDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid GIF: {e}")))?;
            let (w, h) = dec.dimensions();
            validate_image_dims(w, h)?;
            let mut idx = 0usize;
            for frame in dec.into_frames() {
                let _ = frame.map_err(|e| Error::format(format!("Damaged GIF frame: {e}")))?;
                if idx == page {
                    return Ok((w, h));
                }
                idx += 1;
                if idx > MAX_IMAGE_PAGES {
                    return Err(Error::limit("Image frame count exceeds 4096"));
                }
            }
            Err(Error::argument("Image page index out of range"))
        }
        ImageFormat::WebP => {
            let dec = WebPDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid WebP: {e}")))?;
            let (w, h) = dec.dimensions();
            validate_image_dims(w, h)?;
            if page == 0 {
                return Ok((w, h));
            }
            if !dec.has_animation() {
                return Err(Error::argument("Image page index out of range"));
            }
            let mut idx = 0usize;
            for frame in dec.into_frames() {
                let _ = frame.map_err(|e| Error::format(format!("Damaged WebP frame: {e}")))?;
                if idx == page {
                    return Ok((w, h));
                }
                idx += 1;
                if idx > MAX_IMAGE_PAGES {
                    return Err(Error::limit("Image frame count exceeds 4096"));
                }
            }
            Err(Error::argument("Image page index out of range"))
        }
        ImageFormat::Tiff => {
            let mut dec = TiffDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid TIFF: {e}")))?;
            let mut idx = 0usize;
            loop {
                let (w, h) = dec
                    .dimensions()
                    .map_err(|e| Error::format(format!("Invalid TIFF dimensions: {e}")))?;
                validate_image_dims(w, h)?;
                if idx == page {
                    return Ok((w, h));
                }
                if !dec.more_images() {
                    return Err(Error::argument("Image page index out of range"));
                }
                dec.next_image()
                    .map_err(|e| Error::format(format!("Damaged TIFF page: {e}")))?;
                idx += 1;
                if idx >= MAX_IMAGE_PAGES {
                    return Err(Error::limit("TIFF page count exceeds 4096"));
                }
            }
        }
        ImageFormat::Avif => {
            let (w, h, pages) = avif_probe(data)?;
            if page >= pages {
                return Err(Error::argument("Image page index out of range"));
            }
            Ok((w, h))
        }
        _ => Err(Error::unsupported(
            "Image codec is not enabled in this build",
        )),
    }
}

/// Return `(width, height)` for every frame/page in one pass (bounded by
/// [`MAX_IMAGE_PAGES`]). Used by multi-page fixed-page readers such as CBZ.
pub fn image_page_sizes(data: &[u8]) -> Result<Vec<(u32, u32)>> {
    let fmt = detect_image_format(data)?;
    match fmt {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp => {
            let (w, h) = image_page_dimensions(data, 0)?;
            Ok(vec![(w, h)])
        }
        ImageFormat::Gif => gif_structure_sizes(data),
        ImageFormat::WebP => {
            let dec = WebPDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid WebP: {e}")))?;
            let dims = dec.dimensions();
            validate_image_dims(dims.0, dims.1)?;
            if !dec.has_animation() {
                return Ok(vec![dims]);
            }
            let mut sizes = Vec::new();
            for frame in dec.into_frames() {
                let _ = frame.map_err(|e| Error::format(format!("Damaged WebP frame: {e}")))?;
                sizes.push(dims);
                if sizes.len() > MAX_IMAGE_PAGES {
                    return Err(Error::limit("WebP frame count exceeds 4096"));
                }
            }
            if sizes.is_empty() {
                return Err(Error::format("Image contains no frames"));
            }
            Ok(sizes)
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
                return Err(Error::argument("Image page index out of range"));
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
            Err(Error::argument("Image page index out of range"))
        }
        ImageFormat::WebP => {
            let dec = WebPDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid WebP: {e}")))?;
            let (w, h) = dec.dimensions();
            validate_image_dims(w, h)?;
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
            Err(Error::argument("Image page index out of range"))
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
                    return Err(Error::argument("Image page index out of range"));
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
