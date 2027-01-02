// SPDX-License-Identifier: MIT

//! Drawing device trait and ISO 32000 software compositing surface for PDF
//! rendering, supporting isolated, non-isolated, knockout, RGB and DeviceCMYK
//! transparency groups, soft masks, alpha-is-shape, and procedural shading.

#![allow(clippy::many_single_char_names)]

use std::borrow::Cow;
use std::sync::Arc;

use exreader_core::bitmap::{Bitmap, PixelFormat};
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::viewport::apply_matrix;
use hayro_interpret::kurbo::{Affine, BezPath, PathEl, Point};

use super::color::rgb_to_gray_srgb;
use super::raster;

mod packed;
mod solid;

/// Fill path flag (`EXR_DRAW_FILL`).
pub const DRAW_FILL: u32 = 1;
/// Stroke path flag (`EXR_DRAW_STROKE`).
pub const DRAW_STROKE: u32 = 2;

/// Grayscale luminance image mask mode (`EXR_MASK_GRAY`).
pub const MASK_GRAY: u32 = 1;
/// Alpha image mask mode (`EXR_MASK_ALPHA`).
pub const MASK_ALPHA: u32 = 2;

/// Isolated transparency group flag (`EXR_GROUP_ISOLATED`).
pub const GROUP_ISOLATED: u32 = 1;
/// Knockout transparency group flag (`EXR_GROUP_KNOCKOUT`).
pub const GROUP_KNOCKOUT: u32 = 2;
/// Select DeviceCMYK for group compositing (`EXR_GROUP_CMYK`).
pub const GROUP_CMYK: u32 = 0x200;
/// Select DeviceRGB for group compositing (`EXR_GROUP_RGB`).
pub const GROUP_RGB: u32 = 0x400;
/// Select DeviceGray for group compositing. Paint sources already deliver equal
/// RGB components, so targets without gray groups may composite in RGB.
pub const GROUP_GRAY: u32 = 0x800;

/// Apply constant alpha and the soft mask to shape (`EXR_ALPHA_CONSTANT_SHAPE`).
pub const ALPHA_CONSTANT_SHAPE: u32 = 1;
/// Treat image alpha as shape (`EXR_ALPHA_IMAGE_SHAPE`).
pub const ALPHA_IMAGE_SHAPE: u32 = 2;

/// Path fill rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PdfFillRule {
    /// Non-zero winding rule.
    #[default]
    NonZero,
    /// Even-odd parity rule.
    EvenOdd,
}

/// Stroke line cap style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PdfLineCap {
    /// Flat butt cap.
    #[default]
    Butt,
    /// Semicircular round cap.
    Round,
    /// Projecting square cap.
    Square,
}

/// Stroke line join style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PdfLineJoin {
    /// Sharp miter join.
    #[default]
    Miter,
    /// Circular round join.
    Round,
    /// Flat bevel join.
    Bevel,
}

/// Stroke parameters for path painting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfPathStroke {
    /// Stroke width in stroke space.
    pub width: f64,
    /// Miter limit ratio.
    pub miter_limit: f64,
    /// Line cap style.
    pub cap: PdfLineCap,
    /// Line join style.
    pub join: PdfLineJoin,
}

impl Default for PdfPathStroke {
    fn default() -> Self {
        Self {
            width: 1.0,
            miter_limit: 10.0,
            cap: PdfLineCap::Butt,
            join: PdfLineJoin::Miter,
        }
    }
}

/// Path paint style in straight RGBA plus stroke options.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfPathStyle {
    /// Fill color as straight `0xRRGGBBAA`.
    pub fill: u32,
    /// Stroke color as straight `0xRRGGBBAA`.
    pub stroke: u32,
    /// Bitmask of `DRAW_FILL` and `DRAW_STROKE`.
    pub flags: u32,
    /// Path fill rule.
    pub rule: PdfFillRule,
    /// Stroke geometry parameters.
    pub line: PdfPathStroke,
    /// Dash pattern lengths.
    pub dashes: Vec<f64>,
    /// Starting offset into `dashes`.
    pub dash_phase: f64,
    /// Optional stroke-space matrix.
    pub stroke_matrix: Option<[f64; 6]>,
}

impl Default for PdfPathStyle {
    fn default() -> Self {
        Self {
            fill: 0x0000_00ff,
            stroke: 0x0000_00ff,
            flags: DRAW_FILL,
            rule: PdfFillRule::NonZero,
            line: PdfPathStroke::default(),
            dashes: Vec::new(),
            dash_phase: 0.0,
            stroke_matrix: None,
        }
    }
}

/// Ordered graphics-state events for drawing devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdfDrawState {
    /// Push graphics state.
    Save,
    /// Pop graphics state.
    Restore,
    /// Start a clip union.
    BeginClip,
    /// Intersect the completed clip union.
    EndClip,
}

/// ISO 32000 blend modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum PdfBlendMode {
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

/// Image layer with optional mask and preblend RGB matte.
#[derive(Debug, Clone)]
pub struct PdfImageLayer {
    /// Source RGBA or grayscale pixels.
    pub bitmap: Bitmap,
    /// Optional soft/luminance mask.
    pub mask: Option<Box<PdfImageLayer>>,
    /// Bilinear interpolation when `true`, nearest-neighbor when `false`.
    pub interpolate: bool,
    /// `MASK_GRAY` or `MASK_ALPHA` (0 defaults to `MASK_ALPHA`).
    pub mask_mode: u32,
    /// Optional preblend RGB matte color in `[0.0, 1.0]`.
    pub matte: Option<[f64; 3]>,
}

/// One straight-color sample with intrinsic shape and opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfPaintSample {
    /// RGB in the first three entries, or four DeviceCMYK inks.
    pub components: [f64; 4],
    /// Fraction of the element occupying this sample.
    pub shape: f64,
    /// Opacity independent of shape.
    pub opacity: f64,
}

/// Procedural paint source sampled in shading coordinates.
pub trait PdfPaintSource {
    /// For each device axis, return a source-coordinate limit within
    /// which samples are constant along that axis, or None. Both source
    /// coordinates must stay within ±limit. Reused samples must have no
    /// side effects or additional evaluation costs.
    fn constant_axes(&self, _inverse: [f64; 6], _space: u32) -> [Option<f64>; 2] {
        [None; 2]
    }
    /// Optional extension of a constant row for an opaque RGB source.
    /// Within ±limit in both coordinates, all samples must be side-effect
    /// free, have unit shape and opacity, and vary along each device row by
    /// at most the supplied component error (in units of 0 to 1).
    /// Only usable when rounding every endpoint produces the same byte.
    fn rgb_row_bound(&self, _inverse: [f64; 6]) -> Option<(f64, f64)> {
        None
    }
    /// Whether the axial gradient has more than 255 device samples per ramp.
    fn dither(&self, _inverse: [f64; 6]) -> bool {
        false
    }
    /// Sample at `(x, y)` in source space for `GROUP_RGB` or `GROUP_CMYK`.
    fn sample(&mut self, x: f64, y: f64, space: u32) -> Result<PdfPaintSample>;
    /// Finite source-space box `[x0, y0, x1, y1]` of the paint geometry,
    /// without extensions. Targets that only accept bitmaps sample this box.
    fn bounds(&self) -> Option<[f64; 4]> {
        None
    }
}

impl<F: FnMut(f64, f64, u32) -> Result<PdfPaintSample>> PdfPaintSource for F {
    fn sample(&mut self, x: f64, y: f64, space: u32) -> Result<PdfPaintSample> {
        self(x, y, space)
    }
}

/// Synchronous drawing target for PDF interpretation.
pub trait PdfDevice {
    /// Query device extent `(width, height)` in pixels, if bounded.
    fn extent(&self) -> Result<Option<(u32, u32)>>;
    /// Conservative device rectangle [left, top, right, bottom] for soft
    /// masks applied under the current clip. Unknown means the full extent.
    fn mask_viewport(&self) -> Option<[u32; 4]> {
        None
    }
    /// Query the active compositing space (`GROUP_RGB` or `GROUP_CMYK`).
    fn image_space(&self) -> u32 {
        GROUP_RGB
    }
    /// Whether this device applies pixel-size-dependent text fitting.
    /// Vector targets receive the unhinted outline by default.
    fn raster_text(&self) -> bool {
        false
    }
    /// Raster targets may reduce a large image mask before compositing.
    /// Vector consumers require the original sample grid.
    fn accepts_reduced_masks(&self) -> bool {
        false
    }
    /// Whether paths should carry native DeviceCMYK inks.
    fn wants_path_inks(&self) -> bool {
        self.image_space() == GROUP_CMYK
    }
    /// Whether images are painted at all. A target that declines them never
    /// causes image data to be decoded.
    fn wants_images(&self) -> bool {
        true
    }
    /// Paint a path, optionally with native CMYK fill and stroke inks.
    fn path(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
    ) -> Result<()>;
    /// Paint an embedded glyph. Vector consumers retain the unsnapped pen.
    fn embedded_glyph(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
        _simple: bool,
    ) -> Result<()> {
        self.path(path, matrix, style, inks)
    }
    /// Paint an embedded glyph flagged as having overlapping contours.
    /// Vector targets keep the ordinary outline and fill rule.
    fn overlapping_glyph(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
        simple: bool,
    ) -> Result<()> {
        self.embedded_glyph(path, matrix, style, inks, simple)
    }
    /// Paint a Type 1 outline using geometric coverage of its cubic curves.
    fn type1_glyph(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
        simple: bool,
    ) -> Result<()> {
        self.embedded_glyph(path, matrix, style, inks, simple)
    }
    /// Paint an embedded Type1C outline. Only display devices need a
    /// different tone response. Vector devices retain the original transform.
    fn type1c_glyph(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
        simple: bool,
    ) -> Result<()> {
        self.embedded_glyph(path, matrix, style, inks, simple)
    }
    /// Paint a glyph using its original vector coverage. The color may
    /// already have been converted from a space that disallows a mask.
    fn glyph_outline(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
    ) -> Result<()> {
        self.path(path, matrix, style, inks)
    }
    /// Paint a substituted text outline. Display devices may adjust coverage
    /// for opaque text while vector devices retain geometric outlines.
    fn substitute_glyph(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
    ) -> Result<()> {
        self.path(path, matrix, style, inks)
    }
    /// Paint an image layer, optionally with native CMYK inks.
    fn image(
        &mut self,
        layer: &PdfImageLayer,
        inks: Option<&Bitmap>,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()>;
    /// Apply a clip or add to an open clip union.
    fn clip(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        rule: PdfFillRule,
        accumulate: bool,
    ) -> Result<()>;
    /// Handle an ordered graphics-state event.
    fn state(&mut self, event: PdfDrawState) -> Result<()>;
    /// Set the current blend mode.
    fn blend(&mut self, mode: PdfBlendMode) -> Result<()>;
    /// Begin a transparency group.
    fn begin_group(&mut self, opacity: f64, mode: PdfBlendMode, flags: u32) -> Result<()>;
    /// End the innermost transparency group.
    fn end_layer(&mut self, commit: bool) -> Result<()>;
    /// Set or clear the device-space soft mask.
    fn soft_mask(&mut self, mask: Option<&[u8]>, width: u32, height: u32) -> Result<()>;
    /// Paint a pre-rasterized shading bitmap.
    fn shading(&mut self, bitmap: &Bitmap, matrix: [f64; 6]) -> Result<()>;
    /// Set shape/opacity source flags (`ALPHA_CONSTANT_SHAPE`, `ALPHA_IMAGE_SHAPE`).
    fn alpha_source(&mut self, flags: u32) -> Result<()>;
    /// Sample a procedural paint source through the current clip and state.
    fn paint(
        &mut self,
        source: &mut dyn PdfPaintSource,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()>;
    /// Charge work against the page raster budget, if tracked.
    fn charge_work(&mut self, _units: usize) -> Result<()> {
        Ok(())
    }
    /// Query remaining layer byte budget if applicable (0 = default/unbounded).
    fn layer_budget(&self) -> usize {
        0
    }
    /// Query remaining mask byte budget if applicable (0 = default/unbounded).
    fn mask_budget(&self) -> usize {
        0
    }
}

/// Configuration for [`PdfCanvas`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfCanvasConfig {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Output channels (`0` or `4` -> RGBA8, `1` -> Gray8).
    pub channels: u32,
    /// Initial background color as straight `0xRRGGBBAA`.
    pub background: u32,
    /// Maximum aggregate clip/mask buffer budget in bytes (`0` -> 64 MiB).
    pub mask_budget: usize,
    /// Maximum aggregate group layer buffer budget in bytes (`0` -> 64 MiB).
    pub layer_budget: usize,
    /// Maximum raster work units (`0` -> 268,435,456).
    pub work_budget: usize,
}

pub(crate) const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
type Mask = Arc<Vec<u8>>;
type Color = [f64; 4];
const SAMPLES: [(f64, f64); 4] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];

#[inline]
fn unit(v: u8) -> f64 {
    f64::from(v) / 255.0
}

#[inline]
pub(crate) fn byte(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Default ICC conversion between DeviceCMYK and display RGB. Each drawing
/// thread opens the bundled profile once and reuses its transforms.
#[cfg(any(feature = "icc", feature = "portable-icc"))]
mod display {
    use super::super::profile::{IccProfile, Intent};
    use super::{GROUP_CMYK, GROUP_GRAY, GROUP_RGB};
    use exreader_core::error::{Control, Error, Result, check_cancelled};
    use std::cell::{Cell, RefCell};

    const SLOTS: usize = 256;

    /// Direct-mapped cache of exact inputs. Flat paint repeats few colors.
    struct Memo<const I: usize, const O: usize>(Vec<([u64; I], [f64; O])>);

    impl<const I: usize, const O: usize> Memo<I, O> {
        fn new() -> Self {
            // The initial key is a NaN, which no converted input contains.
            Self(vec![([u64::MAX; I], [0.0; O]); SLOTS])
        }
        fn get(
            &mut self,
            input: [f64; I],
            convert: impl FnOnce() -> Result<[f64; O]>,
        ) -> Result<[f64; O]> {
            let key = input.map(f64::to_bits);
            let hash = key.iter().fold(0_u64, |hash, &bits| {
                (hash.rotate_left(5) ^ bits).wrapping_mul(0x517c_c1b7_2722_0a95)
            });
            let slot = &mut self.0[(hash >> 56) as usize];
            if slot.0 != key {
                *slot = (key, convert()?);
            }
            Ok(slot.1)
        }
    }

    struct Display {
        profile: IccProfile,
        forward: Memo<4, 3>,
        inverse: Memo<3, 4>,
    }

    thread_local! {
        static DISPLAY: RefCell<Option<Display>> = const { RefCell::new(None) };
        // Pixel conversions have no result channel. The enclosing canvas
        // operation reports the first failure through `settle`.
        static FAULT: Cell<Option<Error>> = const { Cell::new(None) };
    }

    fn with<T>(
        control: Option<&Control<'_>>,
        op: impl FnOnce(&mut Display) -> Result<T>,
    ) -> Result<T> {
        DISPLAY.with_borrow_mut(|slot| {
            if slot.is_none() {
                *slot = Some(Display {
                    profile: IccProfile::default_cmyk(control)?,
                    forward: Memo::new(),
                    inverse: Memo::new(),
                });
            }
            op(slot.as_mut().expect("opened display profile"))
        })
    }

    fn defer<const N: usize>(result: Result<[f64; N]>) -> [f64; N] {
        result.unwrap_or_else(|error| {
            FAULT.set(Some(FAULT.take().unwrap_or(error)));
            [0.0; N]
        })
    }

    /// Open the display profile before entering a pixel loop.
    pub(super) fn prepare(control: Option<&Control<'_>>) -> Result<()> {
        check_cancelled(control)?;
        with(control, |_| Ok(()))
    }

    /// Fail an operation if one of its pixel conversions failed.
    pub(super) fn settle<T>(result: Result<T>) -> Result<T> {
        let fault = FAULT.take();
        result.and_then(|value| fault.map_or(Ok(value), Err))
    }

    pub(super) fn cmyk_to_rgb(cmyk: [f64; 4]) -> [f64; 3] {
        defer(with(None, |display| {
            let Display {
                profile, forward, ..
            } = display;
            forward.get(cmyk, || profile.to_rgb(&cmyk, Intent::RelativeColorimetric))
        }))
    }

    pub(super) fn cmyk_from_rgb(rgb: [f64; 3]) -> [f64; 4] {
        defer(with(None, |display| {
            let Display {
                profile, inverse, ..
            } = display;
            inverse.get(rgb, || profile.from_rgb(rgb))
        }))
    }

    /// Finished RGB sources reach an ink group as display bytes.
    pub(super) fn paint_rgb(rgb: [f64; 3]) -> [f64; 3] {
        rgb.map(|v| super::unit(super::byte(v)))
    }

    /// Extra work per pixel when a group commit changes color space.
    pub(super) fn commit_work(from: u32, to: u32) -> usize {
        match (from, to) {
            (GROUP_CMYK, GROUP_RGB | GROUP_GRAY) => 64,
            (GROUP_RGB | GROUP_GRAY, GROUP_CMYK) => 96,
            _ => 0,
        }
    }
}

/// Device formulas have no profile state, deferred failures or extra cost.
#[cfg(not(any(feature = "icc", feature = "portable-icc")))]
mod display {
    use exreader_core::error::{Control, Result};

    #[allow(clippy::unnecessary_wraps)]
    pub(super) fn prepare(_control: Option<&Control<'_>>) -> Result<()> {
        Ok(())
    }
    pub(super) fn settle<T>(result: Result<T>) -> Result<T> {
        result
    }
    pub(super) fn cmyk_to_rgb(cmyk: [f64; 4]) -> [f64; 3] {
        [
            (1.0 - (cmyk[0] + cmyk[3]).min(1.0)).clamp(0.0, 1.0),
            (1.0 - (cmyk[1] + cmyk[3]).min(1.0)).clamp(0.0, 1.0),
            (1.0 - (cmyk[2] + cmyk[3]).min(1.0)).clamp(0.0, 1.0),
        ]
    }
    pub(super) fn cmyk_from_rgb(rgb: [f64; 3]) -> [f64; 4] {
        let max = rgb[0].max(rgb[1]).max(rgb[2]);
        [max - rgb[0], max - rgb[1], max - rgb[2], 1.0 - max]
    }
    pub(super) fn paint_rgb(rgb: [f64; 3]) -> [f64; 3] {
        rgb
    }
    pub(super) fn commit_work(_from: u32, _to: u32) -> usize {
        0
    }
}

#[inline]
fn rgb([r, g, b, _]: [u8; 4]) -> Color {
    [unit(r), unit(g), unit(b), 0.0]
}

/// Convert color between `GROUP_RGB`, `GROUP_GRAY`, and `GROUP_CMYK`. Inks use
/// the default profile when ICC is enabled, otherwise ISO 32000 device formulas.
#[inline]
pub(crate) fn convert_space(c: Color, from: u32, to: u32) -> Color {
    if from == to {
        return c;
    }
    let rgb = if from == GROUP_CMYK && cfg!(any(feature = "icc", feature = "portable-icc")) {
        cmyk_to_rgb(c)
    } else if from == GROUP_CMYK {
        [
            (1.0 - c[0] - c[3]).max(0.0),
            (1.0 - c[1] - c[3]).max(0.0),
            (1.0 - c[2] - c[3]).max(0.0),
        ]
    } else {
        [c[0], c[1], c[2]]
    };
    if to == GROUP_RGB {
        return [rgb[0], rgb[1], rgb[2], 0.0];
    }
    if to == GROUP_GRAY {
        let g = rgb_to_gray_srgb(rgb);
        return [g, g, g, 0.0];
    }
    display::cmyk_from_rgb(rgb)
}

/// Convert the finished color of an image or group before blending it.
fn convert_source(c: Color, from: u32, to: u32) -> Color {
    if from != GROUP_CMYK && to == GROUP_CMYK {
        display::cmyk_from_rgb(display::paint_rgb([c[0], c[1], c[2]]))
    } else {
        convert_space(c, from, to)
    }
}

/// Convert DeviceCMYK `[c, m, y, k]` to RGB `[r, g, b]` in `[0, 1]`.
#[inline]
pub(crate) fn cmyk_to_rgb(cmyk: [f64; 4]) -> [f64; 3] {
    display::cmyk_to_rgb(cmyk)
}

fn blend_rgb(d: [f64; 3], s: [f64; 3], mode: PdfBlendMode) -> [f64; 3] {
    match mode {
        PdfBlendMode::Normal => s,
        PdfBlendMode::Multiply => [d[0] * s[0], d[1] * s[1], d[2] * s[2]],
        PdfBlendMode::Screen => [
            d[0] + s[0] - d[0] * s[0],
            d[1] + s[1] - d[1] * s[1],
            d[2] + s[2] - d[2] * s[2],
        ],
        PdfBlendMode::Overlay => [
            hard_light(s[0], d[0]),
            hard_light(s[1], d[1]),
            hard_light(s[2], d[2]),
        ],
        PdfBlendMode::Darken => [d[0].min(s[0]), d[1].min(s[1]), d[2].min(s[2])],
        PdfBlendMode::Lighten => [d[0].max(s[0]), d[1].max(s[1]), d[2].max(s[2])],
        PdfBlendMode::ColorDodge => [dodge(d[0], s[0]), dodge(d[1], s[1]), dodge(d[2], s[2])],
        PdfBlendMode::ColorBurn => [burn(d[0], s[0]), burn(d[1], s[1]), burn(d[2], s[2])],
        PdfBlendMode::HardLight => [
            hard_light(d[0], s[0]),
            hard_light(d[1], s[1]),
            hard_light(d[2], s[2]),
        ],
        PdfBlendMode::SoftLight => [
            soft_light(d[0], s[0]),
            soft_light(d[1], s[1]),
            soft_light(d[2], s[2]),
        ],
        PdfBlendMode::Difference => [
            (d[0] - s[0]).abs(),
            (d[1] - s[1]).abs(),
            (d[2] - s[2]).abs(),
        ],
        PdfBlendMode::Exclusion => [
            d[0] + s[0] - 2.0 * d[0] * s[0],
            d[1] + s[1] - 2.0 * d[1] * s[1],
            d[2] + s[2] - 2.0 * d[2] * s[2],
        ],
        PdfBlendMode::Hue => set_lum(set_sat(s, sat(d)), lum(d)),
        PdfBlendMode::Saturation => set_lum(set_sat(d, sat(s)), lum(d)),
        PdfBlendMode::Color => set_lum(s, lum(d)),
        PdfBlendMode::Luminosity => set_lum(d, lum(s)),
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

fn clip_color(mut c: [f64; 3]) -> [f64; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    if n < 0.0 {
        let denom = l - n;
        if denom > 0.0 {
            for ch in &mut c {
                *ch = l + ((*ch - l) * l) / denom;
            }
        }
    }
    if x > 1.0 {
        let denom = x - l;
        if denom > 0.0 {
            for ch in &mut c {
                *ch = l + ((*ch - l) * (1.0 - l)) / denom;
            }
        }
    }
    c
}

fn set_lum(c: [f64; 3], l: f64) -> [f64; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn sat(c: [f64; 3]) -> f64 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let mut idx = [0usize, 1, 2];
    if c[idx[0]] > c[idx[1]] {
        idx.swap(0, 1);
    }
    if c[idx[1]] > c[idx[2]] {
        idx.swap(1, 2);
    }
    if c[idx[0]] > c[idx[1]] {
        idx.swap(0, 1);
    }
    let mut out = [0.0; 3];
    let diff = c[idx[2]] - c[idx[0]];
    if diff > 0.0 {
        out[idx[1]] = ((c[idx[1]] - c[idx[0]]) * s) / diff;
        out[idx[2]] = s;
    }
    out
}

fn blend(d: Color, s: Color, mode: PdfBlendMode, space: u32) -> Color {
    if mode == PdfBlendMode::Normal {
        return s;
    }
    let additive = |c: Color| {
        if space == GROUP_CMYK {
            c.map(|v| 1.0 - v)
        } else {
            c
        }
    };
    let d = additive(d);
    let s = additive(s);
    let [r, g, b] = blend_rgb([d[0], d[1], d[2]], [s[0], s[1], s[2]], mode);
    let k = if space == GROUP_CMYK {
        match mode {
            PdfBlendMode::Hue | PdfBlendMode::Saturation | PdfBlendMode::Color => d[3],
            PdfBlendMode::Luminosity => s[3],
            _ => blend_rgb([d[3]; 3], [s[3]; 3], mode)[0],
        }
    } else {
        0.0
    };
    additive([r, g, b, k])
}

/// Four-tap filtering precedes page-relative dithering. A ramp may
/// repeat its filtered color along an axis, but never its Bayer phase.
struct PaintGrid<'a> {
    source: &'a mut dyn PdfPaintSource,
    inv: [f64; 6],
    phase: Option<(u32, u32)>,
    space: u32,
}
impl PaintGrid<'_> {
    fn filtered(&mut self, x: u32, y: u32) -> Result<Element> {
        let Self {
            source, inv, space, ..
        } = self;
        let (inv, space) = (*inv, *space);
        let count = if space == GROUP_CMYK { 4 } else { 3 };
        let mut p = Element::default();
        for (dx, dy) in SAMPLES {
            let (u, v) = apply_matrix(inv, f64::from(x) + dx, f64::from(y) + dy);
            if !(u.is_finite() && v.is_finite()) {
                return Err(Error::limit("Paint source sample exceeds precision"));
            }
            let s = source.sample(u, v, space)?;
            if ![s.shape, s.opacity]
                .iter()
                .chain(&s.components[..count])
                .all(|v| (0.0..=1.0).contains(v))
            {
                return Err(Error::argument("Invalid paint sample"));
            }
            let a = s.shape * s.opacity * 0.25;
            p.shape += s.shape * 0.25;
            p.alpha += a;
            for i in 0..count {
                p.color[i] += a * s.components[i];
            }
        }
        if p.alpha > 0.0 {
            p.color = p.color.map(|v| v / p.alpha);
        }
        Ok(p)
    }

    fn stable_row(&self, sample: Element, error: f64) -> bool {
        // For one period of the Bayer matrix, the union of all rounding
        // boundaries is (n + 0.5) / 64 in byte units. Include all phases,
        // also when a tile is narrower than one period.
        let steps = if self.phase.is_some() { 64. } else { 1. };
        let bound = |v: f64| (v * 255. * steps + 0.5).floor().to_bits();
        sample.color[..3]
            .iter()
            .all(|&v| bound(v - error) == bound(v + error))
    }

    fn quantize(&self, mut p: Element, x: u32, y: u32) -> Element {
        let phase = self.phase;
        let space = self.space;
        if p.alpha > 0. {
            if let Some((ox, oy)) = phase {
                // Bayer thresholds belong to page pixels, including when tiled.
                let (i, j) = (x.wrapping_add(ox), y.wrapping_add(oy));
                let a = i ^ j;
                let rank = ((a & 1) << 5)
                    | ((i & 1) << 4)
                    | ((a & 2) << 2)
                    | ((i & 2) << 1)
                    | ((a & 4) >> 1)
                    | ((i & 4) >> 2);
                let threshold = (f64::from(rank) + 0.5) / 64.;
                p.color = p.color.map(|v| (v * 255. + threshold).floor() / 255.);
            } else if space != GROUP_CMYK {
                // Native paint_rgb packs the unassociated color
                // before combining it with a fractional clip.
                p.color = p.color.map(|v| unit(byte(v)));
            }
        }
        p
    }
}

#[derive(Clone, Copy, Default)]
struct Element {
    color: Color,
    alpha: f64,
    shape: f64,
}

impl Element {
    fn pixel(p: [u8; 4]) -> Self {
        Self {
            color: rgb(p),
            alpha: unit(p[3]),
            shape: 1.0,
        }
    }
    fn in_space(mut self, from: u32, to: u32) -> Self {
        self.color = convert_space(self.color, from, to);
        self
    }
    fn over(self, old: Self, knockout: bool) -> Self {
        let retained = old.alpha * (1.0 - if knockout { self.shape } else { self.alpha });
        let alpha = self.alpha + retained;
        let color = if alpha > 0.0 {
            std::array::from_fn(|i| (self.color[i] * self.alpha + old.color[i] * retained) / alpha)
        } else {
            [0.0; 4]
        };
        Self {
            color,
            alpha,
            shape: self.shape + old.shape * (1.0 - self.shape),
        }
    }
    fn mix(&mut self, d: Self, mode: PdfBlendMode, space: u32, packed: bool) {
        // Only an opaque byte-backed canvas uses the symmetric 8-bit
        // Exclusion product. Group buffers keep the floating-point result.
        let b = if mode == PdfBlendMode::Exclusion && d.alpha >= 1.0 && self.alpha >= 1.0 && packed
        {
            std::array::from_fn(|k| {
                let a = u32::from(byte(d.color[k]));
                let b = u32::from(byte(self.color[k]));
                unit((a + b - 2 * (a * b).div_ceil(256)) as u8)
            })
        } else {
            blend(d.color, self.color, mode, space)
        };
        for (v, mixed) in self.color.iter_mut().zip(b) {
            *v += d.alpha * (mixed - *v);
        }
    }
    fn rgba(self, space: u32) -> [u8; 4] {
        let [r, g, b, _] = convert_space(self.color, space, GROUP_RGB).map(byte);
        [r, g, b, byte(self.alpha)]
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Bounds {
    l: u32,
    t: u32,
    r: u32,
    b: u32,
}

impl Bounds {
    pub(super) fn left(self) -> u32 {
        self.l
    }
    pub(super) fn top(self) -> u32 {
        self.t
    }
    /// Pixels touched by the control box of `path`.
    fn around(self, path: &BezPath, matrix: [f64; 6]) -> Self {
        // Every placed glyph comes here. Do not allocate a transformed path.
        let affine = Affine::new(matrix);
        let (mut l, mut t) = (f64::INFINITY, f64::INFINITY);
        let (mut r, mut b) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut add = |p: Point| {
            let p = affine * p;
            l = l.min(p.x);
            t = t.min(p.y);
            r = r.max(p.x);
            b = b.max(p.y);
        };
        for &el in path.elements() {
            match el {
                PathEl::MoveTo(p) | PathEl::LineTo(p) => add(p),
                PathEl::QuadTo(c, p) => {
                    add(c);
                    add(p);
                }
                PathEl::CurveTo(c, d, p) => {
                    add(c);
                    add(d);
                    add(p);
                }
                PathEl::ClosePath => {}
            }
        }
        // Saturating float casts keep far away geometry outside the region.
        self.crop(
            l.floor() as u32,
            t.floor() as u32,
            r.ceil() as u32,
            b.ceil() as u32,
        )
    }
    pub(super) fn full(w: u32, h: u32) -> Self {
        Self {
            l: 0,
            t: 0,
            r: w,
            b: h,
        }
    }
    fn crop(self, l: u32, t: u32, r: u32, b: u32) -> Self {
        let region = Self {
            l: l.max(self.l),
            t: t.max(self.t),
            r: r.min(self.r),
            b: b.min(self.b),
        };
        if region.l >= region.r || region.t >= region.b {
            Self::default()
        } else {
            region
        }
    }
    pub(super) fn width(self) -> u32 {
        self.r - self.l
    }
    pub(super) fn height(self) -> u32 {
        self.b - self.t
    }
    pub(super) fn area(self) -> usize {
        self.width() as usize * self.height() as usize
    }
    fn union(self, other: Self) -> Self {
        if self.area() == 0 {
            other
        } else if other.area() == 0 {
            self
        } else {
            Self {
                l: self.l.min(other.l),
                t: self.t.min(other.t),
                r: self.r.max(other.r),
                b: self.b.max(other.b),
            }
        }
    }
    fn rows(self) -> std::ops::Range<u32> {
        self.t..self.b
    }
    fn columns(self) -> std::ops::Range<u32> {
        self.l..self.r
    }
    fn contains(self, x: u32, y: u32) -> bool {
        self.columns().contains(&x) && self.rows().contains(&y)
    }
    /// Projection onto separate axes is monotone. Locate the interval
    /// whose two quarter-pixel taps remain inside the source scale.
    fn within_scale(self, inv: [f64; 6], limit: f64) -> Self {
        let [a, b, c, d, e, f] = inv;
        let span = |mut range: std::ops::Range<u32>, scale: f64, offset: f64| {
            let inside = |&p: &u32| {
                [0.25, 0.75]
                    .into_iter()
                    .all(|delta| (scale * (f64::from(p) + delta) + offset).abs() <= limit)
            };
            let lo = range.find(inside)?;
            Some((lo, range.rfind(inside).unwrap_or(lo) + 1))
        };
        let spans = if b == 0. && c == 0. {
            (span(self.columns(), a, e), span(self.rows(), d, f))
        } else if a == 0. && d == 0. {
            (span(self.columns(), b, f), span(self.rows(), c, e))
        } else {
            return Self::default();
        };
        match spans {
            (Some((l, r)), Some((t, b))) => Self { l, t, r, b },
            _ => Self::default(),
        }
    }
    fn index(self, x: u32, y: u32) -> usize {
        ((y - self.t) * self.width() + x - self.l) as usize
    }
    fn tight(self, m: &[u8], width: u32) -> Self {
        let (mut l, mut t, mut r, mut b) = (self.r, self.b, 0, 0);
        for y in self.rows() {
            let row = &m[(y * width + self.l) as usize..(y * width + self.r) as usize];
            if let Some(i) = row.iter().position(|&v| v != 0) {
                l = l.min(self.l + i as u32);
                r = r.max(self.l + row.iter().rposition(|&v| v != 0).unwrap() as u32 + 1);
                t = t.min(y);
                b = y + 1;
            }
        }
        self.crop(l, t, r, b)
    }
    fn transformed_unit(self, m: [f64; 6]) -> Self {
        let p =
            [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|(x, y)| apply_matrix(m, x, y));
        let xs = p.map(|(x, _)| x);
        let ys = p.map(|(_, y)| y);
        let min = |a: [f64; 4]| a.into_iter().fold(f64::INFINITY, f64::min).floor().max(0.0) as u32;
        let max = |a: [f64; 4]| {
            a.into_iter()
                .fold(f64::NEG_INFINITY, f64::max)
                .ceil()
                .max(0.0) as u32
        };
        self.crop(min(xs), min(ys), max(xs), max(ys))
    }
}

#[test]
fn path_bounds_match_the_transformed_control_box() {
    let mut path = BezPath::new();
    path.move_to((-3.25, 2.));
    path.line_to((7.5, 11.125));
    path.quad_to((15., -4.5), (9., 3.));
    path.curve_to((-8., 6.), (4., 19.75), (1., 1.));
    path.close_path();
    let full = Bounds::full(64, 48);
    let sides = |b: Bounds| [b.l, b.t, b.r, b.b];
    for matrix in [
        IDENTITY,
        [1., 0., 0., -1., 20., 30.],
        [0.7, 0.3, -0.4, 1.9, 12.5, 6.25],
        [2., 0., 0., 2., -500., 0.],
        [1e12, 0., 0., 1e12, 0., 0.],
    ] {
        let b = (Affine::new(matrix) * &path).control_box();
        let expected = full.crop(
            b.x0.floor() as u32,
            b.y0.floor() as u32,
            b.x1.ceil() as u32,
            b.y1.ceil() as u32,
        );
        assert_eq!(sides(full.around(&path, matrix)), sides(expected));
    }
    assert_eq!(full.around(&BezPath::new(), IDENTITY).area(), 0);
}

pub(crate) fn inverse_matrix(m: [f64; 6]) -> Result<Option<[f64; 6]>> {
    let [a, b, c, d, e, f] = m;
    if !m.iter().all(|v| v.is_finite()) {
        return Err(Error::argument("Non-finite matrix"));
    }
    // Scale linear terms before taking the determinant so valid extreme scales
    // (e.g. 1e-200) do not underflow det to 0.
    let scale = a.abs().max(b.abs()).max(c.abs()).max(d.abs());
    if scale == 0.0 {
        return Ok(None);
    }
    let (sa, sb, sc, sd) = (a / scale, b / scale, c / scale, d / scale);
    let sdet = sa * sd - sb * sc;
    if !sdet.is_finite() || sdet.abs() < 1e-12 {
        return Ok(None);
    }
    let ia = (sd / sdet) / scale;
    let ib = (-sb / sdet) / scale;
    let ic = (-sc / sdet) / scale;
    let id = (sa / sdet) / scale;
    let ie = -(ia * e + ic * f);
    let if_ = -(ib * e + id * f);
    let inv = [ia, ib, ic, id, ie, if_];
    if !inv.iter().all(|v| v.is_finite()) {
        return Err(Error::argument("Matrix overflow"));
    }
    Ok(Some(inv))
}

/// Keep the native order of operations at texel edges and half-byte ties.
/// The scaled inverse remains necessary when direct products under/overflow.
pub(super) fn texture_inverse(matrix: [f64; 6]) -> Result<Option<[f64; 6]>> {
    let Some(robust) = inverse_matrix(matrix)? else {
        return Ok(None);
    };
    let [a, b, skew, d, tx, ty] = matrix;
    let det = a * d - b * skew;
    if !det.is_normal() {
        return Ok(Some(robust));
    }
    let [xx, xy, yx, yy] = [d, -b, -skew, a].map(|v| v / det);
    let direct = [xx, xy, yx, yy, -(xx * tx + yx * ty), -(xy * tx + yy * ty)];
    Ok(Some(if direct.iter().all(|v| v.is_finite()) {
        direct
    } else {
        robust
    }))
}

#[derive(Copy, Clone)]
pub(super) struct ClipRect {
    // Explicitly returning to the initial point creates a fifth vertex.
    // The general clip converter samples that contour on four scanlines.
    sampled: bool,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl ClipRect {
    #[allow(clippy::float_cmp)]
    pub(super) fn from_path(path: &BezPath, matrix: [f64; 6]) -> Option<Self> {
        let els = path.elements();
        let [
            PathEl::MoveTo(p0),
            PathEl::LineTo(p1),
            PathEl::LineTo(p2),
            PathEl::LineTo(p3),
            last,
        ] = *els
        else {
            return None;
        };
        match last {
            PathEl::ClosePath => {}
            PathEl::LineTo(p) if p == p0 => {}
            _ => return None,
        }
        let pts = [p0, p1, p2, p3].map(|p| apply_matrix(matrix, p.x, p.y));
        if !pts.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
            return None;
        }
        let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = pts;
        if !(x0 == x1 && y1 == y2 && x2 == x3 && y3 == y0
            || y0 == y1 && x1 == x2 && y2 == y3 && x3 == x0)
        {
            return None;
        }
        Some(Self {
            sampled: matches!(last, PathEl::LineTo(_)),
            left: x0.min(x2),
            top: y0.min(y2),
            right: x0.max(x2),
            bottom: y0.max(y2),
        })
    }
    pub(super) fn area_mask(mut self, region: Bounds) -> Vec<u8> {
        // Solid path rectangles use exact pixel overlap for either closing verb.
        self.sampled = false;
        let mut mask = vec![0; region.area()];
        self.fill(&mut mask, region, region);
        mask
    }
    /// Write the coverage of the pixels in `active` into a mask of `region`.
    fn fill(self, mask: &mut [u8], region: Bounds, active: Bounds) {
        let (stride, width) = (region.width() as usize, active.width() as usize);
        let mut above = None;
        for y in active.rows() {
            // Rows which the rectangle covers alike are equal.
            let height = Some(self.height(y).to_bits());
            let at = region.index(active.l, y);
            if above == height {
                mask.copy_within(at - stride..at - stride + width, at);
            } else {
                for (x, value) in active.columns().zip(&mut mask[at..at + width]) {
                    *value = self.at(x, y);
                }
            }
            above = height;
        }
    }
    /// Covered share of a row, in quarters for a sampled rectangle.
    fn height(self, y: u32) -> f64 {
        let y = f64::from(y);
        if !self.sampled {
            return (self.bottom.min(y + 1.0) - self.top.max(y)).max(0.0);
        }
        let lo = ((self.top - y) * 4.0 - 0.5).ceil().clamp(0.0, 4.0);
        let hi = ((self.bottom - y) * 4.0 - 0.5).ceil().clamp(0.0, 4.0);
        hi - lo
    }
    fn spans(self, width: u32) -> bool {
        self.left <= 0.5 / 255.0 && self.right >= f64::from(width) - 0.5 / 255.0
    }
    fn rows(self, height: u32) -> std::ops::Range<u32> {
        let start = (self.top.floor().max(0.0) as u32).min(height);
        let end = (self.bottom.ceil().max(0.0) as u32).min(height);
        start..end
    }
    fn at(self, x: u32, y: u32) -> u8 {
        let x = f64::from(x);
        let width = (self.right.min(x + 1.0) - self.left.max(x)).max(0.0);
        let full = if self.sampled { 63.75 } else { 255.0 };
        (width * self.height(y) * full).round() as u8
    }
}

struct Span {
    rows: std::ops::Range<u32>,
    data: Vec<u8>,
}

impl Span {
    fn at(&self, x: u32, y: u32, width: u32) -> u8 {
        self.row(y, width).map_or(0, |row| row[x as usize])
    }
    fn row(&self, y: u32, width: u32) -> Option<&[u8]> {
        if !self.rows.contains(&y) {
            return None;
        }
        let row = if self.rows.start == y {
            0
        } else if self.rows.end == y + 1 {
            2
        } else {
            1
        };
        Some(&self.data[(row * width) as usize..((row + 1) * width) as usize])
    }
}

#[derive(Clone, Default)]
struct State {
    blend: PdfBlendMode,
    clip: Option<Mask>,
    // Shared clip pixels are immutable. Their nonzero rectangle stays
    // valid for this state, including across Save/Restore and group entry.
    clip_bounds: Option<Bounds>,
    span: Option<Arc<Span>>,
    soft: Option<Mask>,
    alpha_source: u32,
}

/// How a composited element reaches the pixels below it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// A single packed fill or stroke on a byte-backed surface.
    Path { alpha: u8, coverage: u8 },
    /// A floating-point path, combined fill and stroke, or image.
    Paint,
    /// A sampled paint server packs channels before source-over.
    SampledPaint,
    /// A finished group whose alpha keeps full precision.
    Group,
    /// An isolated RGB group painted as a byte image on a byte-backed surface.
    Image,
    /// A sampled image whose RGB and alpha have already been quantized.
    Texture,
}

/// An axial luminosity mask often paints a single constant span per row.
/// Outside the span the group's initial color, alpha and shape are zero.
#[derive(Clone, Default)]
struct MaskRow {
    span: std::ops::Range<usize>,
    value: [f32; 5],
}

impl MaskRow {
    fn paint(&mut self, span: std::ops::Range<usize>, value: [f32; 5]) -> bool {
        if self.span.is_empty() || (span.start <= self.span.start && span.end >= self.span.end) {
            *self = Self { span, value };
            return true;
        }
        if self.span.end < span.start
            || span.end < self.span.start
            || self.value.map(f32::to_bits) != value.map(f32::to_bits)
        {
            return false;
        }
        self.span.start = self.span.start.min(span.start);
        self.span.end = self.span.end.max(span.end);
        true
    }
}

enum Buffer {
    /// RGBA bytes, plus shape where an enclosing knockout group needs it.
    Isolated(Bitmap, Vec<f32>),
    Rgb(Vec<[f32; 5]>),
    Mask(Vec<MaskRow>),
    Inks(Vec<[f32; 6]>),
}

struct Layer {
    region: Bounds,
    data: Buffer,
    isolated: bool,
    knockout: bool,
    // Number of active compositing states on the backdrop chain. Isolated
    // groups always start a fresh chain, even inside another page group.
    composite_depth: usize,
    transparent_backdrop: bool,
    space: u32,
    opacity: f64,
    mode: PdfBlendMode,
    saved: State,
    depth: usize,
    clip_depth: usize,
    bytes: usize,
}

impl Layer {
    fn float_pixel(values: [f32; 5]) -> Element {
        let [r, g, b, alpha, shape] = values.map(f64::from);
        Element {
            color: [r, g, b, 0.],
            alpha,
            shape,
        }
    }

    /// Restore the ordinary float layer on the first gap or color
    /// change. The full allocation was budgeted at group entry.
    fn fill_rgb(&mut self, i: usize, count: usize, value: [f32; 5]) {
        if let Buffer::Mask(rows) = &mut self.data {
            let width = self.region.width() as usize;
            let x = i % width;
            if rows[i / width].paint(x..x + count, value) {
                return;
            }
            let mut pixels = vec![[0.; 5]; self.region.area()];
            for (dest, row) in pixels.chunks_exact_mut(width).zip(rows) {
                dest[row.span.clone()].fill(row.value);
            }
            self.data = Buffer::Rgb(pixels);
        }
        let Buffer::Rgb(pixels) = &mut self.data else {
            unreachable!()
        };
        pixels[i..i + count].fill(value);
    }

    fn get(&self, i: usize) -> Element {
        match &self.data {
            Buffer::Isolated(bitmap, shape) => {
                let mut p = Element::pixel(bitmap.pixels.as_chunks::<4>().0[i]);
                p.shape = shape.get(i).map_or(p.alpha, |&f| f64::from(f));
                p
            }
            Buffer::Rgb(buf) => Self::float_pixel(buf[i]),
            Buffer::Mask(rows) => {
                let width = self.region.width() as usize;
                let row = &rows[i / width];
                if row.span.contains(&(i % width)) {
                    Self::float_pixel(row.value)
                } else {
                    Element::default()
                }
            }
            Buffer::Inks(buf) => {
                let [c, m, y, k, a, f] = buf[i].map(f64::from);
                Element {
                    color: [c, m, y, k],
                    alpha: a,
                    shape: f,
                }
            }
        }
    }
    fn set(&mut self, i: usize, p: Element) {
        let [r, g, b, k] = p.color.map(|x| x as f32);
        match &mut self.data {
            Buffer::Isolated(bitmap, shape) => {
                if let Some(f) = shape.get_mut(i) {
                    *f = p.shape as f32;
                }
                let visible = p.over(Element::default(), false);
                bitmap.pixels.as_chunks_mut::<4>().0[i] = visible.rgba(self.space);
            }
            Buffer::Rgb(buf) => buf[i] = [r, g, b, p.alpha as f32, p.shape as f32],
            Buffer::Mask(_) => self.fill_rgb(i, 1, [r, g, b, p.alpha as f32, p.shape as f32]),
            Buffer::Inks(buf) => buf[i] = [r, g, b, k, p.alpha as f32, p.shape as f32],
        }
    }
}

fn validate_layer(mut layer: Option<&PdfImageLayer>, inks: Option<&Bitmap>) -> Result<()> {
    if let (Some(src), Some(inks)) = (layer, inks)
        && (inks.validate()? != PixelFormat::Rgba8
            || inks.width != src.bitmap.width
            || inks.height != src.bitmap.height
            || src.matte.is_some())
    {
        return Err(Error::argument("Invalid native ink image"));
    }
    let mut depth = 0;
    while let Some(l) = layer {
        l.bitmap.validate()?;
        if l.mask_mode > MASK_ALPHA
            || l.matte
                .is_some_and(|m| m.iter().any(|v| !(0.0..=1.0).contains(v)))
        {
            return Err(Error::argument("Invalid image mask"));
        }
        depth += 1;
        if depth > 16 {
            return Err(Error::limit("Image mask nesting limit exceeded"));
        }
        layer = l.mask.as_deref();
    }
    Ok(())
}

/// Return premultiplied byte-channel sums, intrinsic byte alpha and
/// normalized mask opacity. Keep these units through all four subpixels
/// to avoid rounding between interpolation, mask application and blending.
fn sample_layer(
    src: &Bitmap,
    layer: Option<&PdfImageLayer>,
    inks: Option<&Bitmap>,
    interpolate: bool,
    u: f64,
    v: f64,
) -> ([f64; 4], f64, f64) {
    let axis = |v: f64, n: u32| {
        let s =
            (v * f64::from(n) - if interpolate { 0.5 } else { 0.0 }).clamp(0.0, f64::from(n - 1));
        let i = s as u32;
        let f = if interpolate { s.fract() } else { 0.0 };
        [(i, 1.0 - f), ((i + 1).min(n - 1), f)]
    };
    // The common RGBA plane needs no recursive mask or ink lookup. Keep
    // the generic sampler's tap order and multiply alpha before each color:
    // interpolating straight RGB first would bleed transparent edge colors.
    let horizontal = axis(u, src.width);
    let vertical = axis(v, src.height);
    if src.channels == 4 && inks.is_none() && layer.is_none_or(|l| l.mask.is_none()) {
        let mut red = 0.0;
        let mut green = 0.0;
        let mut blue = 0.0;
        let mut alpha = 0.0;
        for (y, wy) in vertical {
            if wy == 0.0 {
                continue;
            }
            let offset = y as usize * src.stride as usize;
            let row = src.pixels[offset..].as_chunks::<4>().0;
            for (x, wx) in horizontal {
                if wx == 0.0 {
                    continue;
                }
                let pixel = row[x as usize];
                let weight = f64::from(pixel[3]) * (wx * wy);
                red += weight * f64::from(pixel[0]);
                green += weight * f64::from(pixel[1]);
                blue += weight * f64::from(pixel[2]);
                alpha += weight;
            }
        }
        return ([red, green, blue, 0.0], alpha, 1.0);
    }
    let mut color = [0.0; 4];
    let mut alpha = 0.0;
    for (y, wy) in vertical {
        for (x, wx) in horizontal {
            if wx * wy == 0.0 {
                continue;
            }
            let rgba = src.pixel_rgba(x, y).unwrap_or_default();
            let a = f64::from(rgba[3]) * (wx * wy);
            let pixel = inks
                .and_then(|img| img.pixel_rgba(x, y))
                .unwrap_or([rgba[0], rgba[1], rgba[2], 0]);
            for (component, value) in color.iter_mut().zip(pixel) {
                *component += a * f64::from(value);
            }
            alpha += a;
        }
    }
    let mut mask = 1.0;
    if let Some(l) = layer
        && let Some(m) = l.mask.as_deref()
    {
        let ([red, ..], a, nested) = sample_layer(&m.bitmap, Some(m), None, m.interpolate, u, v);
        mask = if l.mask_mode == MASK_GRAY {
            red / 255.0
        } else {
            a * nested
        } / 255.0;
        if let Some(matte) = l.matte
            && mask > 0.0
            && alpha > 0.0
        {
            for (c, bg) in color.iter_mut().zip(matte) {
                *c = ((*c / alpha - (1.0 - mask) * bg * 255.0) / mask).clamp(0.0, 255.0) * alpha;
            }
        }
        for c in &mut color {
            *c *= mask;
        }
    }
    (color, alpha, mask)
}

// Match display coverage in linear light. Transparent exports retain
// geometric alpha for subsequent compositing by their caller.
fn display_curve(color: u32) -> &'static [u8; 256] {
    use std::sync::OnceLock;
    // The display transfer uses just eight foreground luminances.
    static CURVES: [OnceLock<[u8; 256]>; 8] = [const { OnceLock::new() }; 8];
    let expand = |level: u32| (level * 255 + 3) / 7;
    let [r, g, b, _] = color.to_be_bytes().map(|v| expand(u32::from(v >> 5)));
    let level = (54 * r + 183 * g + 19 * b) >> 13;
    CURVES[level as usize].get_or_init(|| {
        let fg = f64::from(expand(level)) / 255.;
        std::array::from_fn(|i| display_coverage(fg, i as u8))
    })
}

fn display_coverage(fg: f64, coverage: u8) -> u8 {
    if matches!(coverage, 0 | 255) {
        return coverage;
    }
    let bg = 1. - fg;
    let linear = |x: f64| {
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    let (src, dst) = (linear(fg), linear(bg));
    let a = unit(coverage);
    let v = dst + (src - dst) * (a + (128. / 255.) * dst * a * (1. - a));
    let gray = if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    };
    byte((gray - bg) / (fg - bg))
}

/// Pure-Rust ISO 32000 compositing canvas implementing [`PdfDevice`].
pub struct PdfCanvas<'a> {
    pub(crate) tile_origin: Option<(u32, u32)>,
    // Also used by soft masks, where the display and text policy of a
    // fixed-page tile must not affect the mask itself.
    pub(crate) image_origin: [u32; 2],
    pub(super) mask_viewport: Option<[u32; 4]>,
    display_text: bool,
    geometric_glyph: bool,
    overlap_glyph: bool,
    type1c_glyph: bool,
    glyph_outline: bool,
    opaque_background: bool,
    // Initial fixed-page paper until the outer group is composited.
    paper: Option<[u8; 4]>,
    bitmap: Bitmap,
    state: State,
    stack: Vec<State>,
    unions: Vec<Vec<u8>>,
    layers: Vec<Layer>,
    mask_budget: usize,
    masks: usize,
    span_bytes: usize,
    spare: Vec<Vec<u8>>,
    stroke_masks: raster::StrokeMasks,
    pub(crate) glyph_masks: raster::GlyphMasks,
    layer_budget: usize,
    layer_bytes: usize,
    work: usize,
    work_budget: usize,
    control: Option<&'a Control<'a>>,
    poisoned: Option<Error>,
}

impl<'a> PdfCanvas<'a> {
    /// Fixed pages always begin with a group. Its RGB pixels can occupy
    /// the output buffer while the unpainted paper is still a single color.
    /// Public canvases may receive arbitrary marks before the first group.
    pub(crate) fn for_page(
        config: &PdfCanvasConfig,
        control: Option<&'a Control<'a>>,
    ) -> Result<Self> {
        if control.is_some() || config.channels != 4 || config.work_budget != 0 {
            return Self::create(config, control);
        }
        let mut canvas = Self::create(
            &PdfCanvasConfig {
                background: 0,
                ..*config
            },
            control,
        )?;
        canvas.opaque_background = config.background & 255 == 255;
        canvas.paper = Some(config.background.to_be_bytes());
        Ok(canvas)
    }

    fn fill_paper(&mut self) {
        if let Some(color) = self.paper.take() {
            self.bitmap.pixels.as_chunks_mut::<4>().0.fill(color);
        }
    }

    /// Create a new compositing surface with optional cancellation control.
    pub fn create(config: &PdfCanvasConfig, control: Option<&'a Control<'a>>) -> Result<Self> {
        check_cancelled(control)?;
        let format = match config.channels {
            0 | 4 => PixelFormat::Rgba8,
            1 => PixelFormat::Gray8,
            _ => return Err(Error::argument("Canvas channels must be 0, 1 or 4")),
        };
        let mask_budget = if config.mask_budget == 0 {
            Limits::DEFAULT_LAYER_BUDGET
        } else {
            config.mask_budget
        };
        let layer_budget = if config.layer_budget == 0 {
            Limits::DEFAULT_LAYER_BUDGET
        } else {
            config.layer_budget
        };
        let work_budget = if config.work_budget == 0 {
            Limits::DEFAULT_WORK_BUDGET
        } else {
            config.work_budget
        };
        Ok(Self {
            tile_origin: None,
            image_origin: [0; 2],
            mask_viewport: None,
            display_text: false,
            geometric_glyph: false,
            overlap_glyph: false,
            type1c_glyph: false,
            glyph_outline: false,
            opaque_background: config.background & 255 == 255,
            paper: None,
            bitmap: Bitmap::filled(config.width, config.height, format, config.background)?,
            state: State::default(),
            stack: Vec::new(),
            unions: Vec::new(),
            layers: Vec::new(),
            mask_budget,
            masks: 0,
            span_bytes: 0,
            spare: Vec::new(),
            stroke_masks: raster::StrokeMasks::default(),
            glyph_masks: raster::GlyphMasks::default(),
            layer_budget,
            layer_bytes: 0,
            work: 0,
            work_budget,
            control,
            poisoned: None,
        })
    }

    /// Consume a healthy, completed canvas into its output [`Bitmap`].
    pub fn take(mut self) -> Result<Bitmap> {
        self.run(|c| {
            if c.layers.is_empty() && c.unions.is_empty() {
                c.fill_paper();
                Ok(())
            } else {
                Err(Error::argument("Unfinished canvas scope"))
            }
        })?;
        Ok(self.bitmap)
    }

    /// Raster work spent so far, so a mask can be charged to its page.
    pub(crate) fn work_used(&self) -> usize {
        self.work
    }

    fn check(&self) -> Result<()> {
        check_cancelled(self.control)
    }

    /// Fixed-page interpretation can transfer the completed mask without
    /// cloning the entire plane. External devices still borrow their input.
    pub(super) fn install_soft_mask(
        &mut self,
        mask: Option<Cow<'_, [u8]>>,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.run(|c| {
            if let Some(mask) = &mask
                && ((width, height) != (c.width(), c.height()) || mask.len() != c.area())
            {
                return Err(Error::argument("Invalid soft mask extent"));
            }
            // The interpreter accounts for active soft masks. The mask
            // budget of the canvas covers clipping only.
            c.state.soft = mask.map(|m| Arc::new(m.into_owned()));
            Ok(())
        })
    }

    fn run<T>(&mut self, op: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if let Some(e) = &self.poisoned {
            return Err(e.clone());
        }
        display::settle(self.check().and_then(|()| op(self)))
            .inspect_err(|e| self.poisoned = Some(e.clone()))
    }

    fn charge(&mut self, cost: usize) -> Result<()> {
        if cost > self.work_budget.saturating_sub(self.work) || self.work > self.work_budget {
            return Err(Error::limit("PDF page render work budget exceeded"));
        }
        self.work += cost;
        Ok(())
    }

    fn blend_cost(&self) -> usize {
        let blend = match self.state.blend {
            PdfBlendMode::Normal => 0,
            PdfBlendMode::Hue
            | PdfBlendMode::Saturation
            | PdfBlendMode::Color
            | PdfBlendMode::Luminosity => 64,
            _ => 24,
        };
        let depth = self.layers.last().map_or(0, |l| l.composite_depth);
        let state = if depth != 0
            || self.state.soft.is_some()
            || self.current_space() == GROUP_GRAY
            || self.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0
        {
            20 + 4 * depth
        } else {
            0
        };
        blend + state
    }

    fn width(&self) -> u32 {
        self.bitmap.width
    }

    fn height(&self) -> u32 {
        self.bitmap.height
    }

    fn area(&self) -> usize {
        self.width() as usize * self.height() as usize
    }

    fn current_space(&self) -> u32 {
        self.layers.last().map_or(GROUP_RGB, |l| l.space)
    }

    /// Account for a full mask even for a small clip. Coverage already
    /// rasterized into a full bitmap can take the slot without a copy.
    fn new_mask(&mut self, coverage: Option<Vec<u8>>) -> Result<Vec<u8>> {
        let spare = self.spare.pop();
        if spare.is_none() {
            let area = self.area().max(1);
            if self.masks >= self.mask_budget / area {
                return Err(Error::limit("PDF soft mask budget exceeded"));
            }
            self.masks += 1;
        }
        if let Some(pixels) = coverage {
            return Ok(pixels);
        }
        if let Some(mut pixels) = spare {
            pixels.fill(0);
            return Ok(pixels);
        }
        Ok(vec![0; self.area()])
    }

    fn release(&mut self, mask: Option<Mask>) {
        if let Some(buf) = mask.and_then(Arc::into_inner) {
            self.spare.push(buf);
        }
    }

    fn release_span(&mut self, span: Option<Arc<Span>>) {
        if let Some(span) = span.and_then(Arc::into_inner) {
            self.span_bytes -= span.data.len();
        }
    }

    fn replace_state(&mut self, state: State) {
        let old = std::mem::replace(&mut self.state, state);
        self.release_span(old.span);
        self.release(old.clip);
    }

    fn region(&self) -> Bounds {
        self.layers
            .last()
            .map_or_else(|| Bounds::full(self.width(), self.height()), |l| l.region)
    }

    fn clipped(&self) -> Bounds {
        let r = self.region();
        self.state.clip.as_ref().map_or_else(
            || {
                self.state.span.as_ref().map_or(r, |span| {
                    r.crop(0, span.rows.start, self.width(), span.rows.end)
                })
            },
            |m| {
                self.state
                    .clip_bounds
                    .unwrap_or_else(|| r.tight(m, self.width()))
            },
        )
    }

    // A geometric mask may bypass compositing only in isolated RGB
    // layers. In particular, even black DeviceGray text in a CMYK page
    // group must retain its original outline and unsnapped position.
    fn allows_text_mask(&self) -> bool {
        self.state.soft.is_none()
            && self
                .layers
                .iter()
                .all(|layer| layer.isolated && !layer.knockout && layer.space == GROUP_RGB)
    }

    fn paint_bounds(&self) -> Bounds {
        let bounds = self.clipped();
        self.mask_viewport
            .map_or(bounds, |[l, t, r, b]| bounds.crop(l, t, r, b))
    }

    fn root_pixel(&self, x: u32, y: u32) -> Element {
        Element::pixel(
            self.paper
                .unwrap_or_else(|| self.bitmap.pixel_rgba(x, y).unwrap_or_default()),
        )
    }

    fn backdrop(&self, depth: usize, x: u32, y: u32) -> Element {
        if depth == 0 {
            return self.root_pixel(x, y);
        }
        let l = &self.layers[depth - 1];
        let base = if l.isolated {
            Element::default()
        } else {
            self.backdrop(depth - 1, x, y).in_space(
                if depth == 1 {
                    GROUP_RGB
                } else {
                    self.layers[depth - 2].space
                },
                l.space,
            )
        };
        if l.knockout {
            base
        } else {
            l.get(l.region.index(x, y)).over(base, false)
        }
    }

    fn clip_value(&self, x: u32, y: u32, index: usize) -> u8 {
        if let Some(span) = &self.state.span {
            return span.at(x, y, self.width());
        }
        self.state.clip.as_ref().map_or(255, |m| m[index])
    }

    fn apply_viewport(&mut self, rect: ClipRect) {
        let (w, h) = (self.width(), self.height());
        let mut rows = rect.rows(h);
        if rows == (0..h)
            && [(0, 0), (0, h - 1), (w - 1, 0), (w - 1, h - 1)]
                .iter()
                .all(|&(x, y)| rect.at(x, y) == 255)
        {
            return;
        }
        let old = self.state.span.take();
        if let Some(prev) = &old {
            rows.start = rows.start.max(prev.rows.start);
            rows.end = rows.end.min(prev.rows.end);
        }
        let mut data = vec![0; w as usize * 4];
        if !rows.is_empty() {
            for (i, y) in [rows.start, (rows.start + 1).min(rows.end - 1), rows.end - 1]
                .into_iter()
                .enumerate()
            {
                for x in 0..w {
                    let before = old.as_ref().map_or(255, |p| p.at(x, y, w));
                    data[i * w as usize + x as usize] =
                        ((u16::from(before) * u16::from(rect.at(x, y)) + 127) / 255) as u8;
                }
            }
        }
        self.release_span(old);
        self.span_bytes += data.len();
        self.state.span = Some(Arc::new(Span { rows, data }));
    }

    // The incoming mask is zero outside active. Intersect only its live
    // pixels, preserving both the full-size mask budget and byte rounding.
    fn intersect(&mut self, mut mask: Vec<u8>, active: Bounds) {
        let width = self.width();
        if let Some(span) = self.state.span.take() {
            for y in active.rows() {
                let row = y as usize * width as usize;
                for x in active.columns() {
                    let a = &mut mask[row + x as usize];
                    let b = span.at(x, y, width);
                    *a = ((u16::from(*a) * u16::from(b) + 127) / 255) as u8;
                }
            }
            self.release_span(Some(span));
        }
        if let Some(prev) = self.state.clip.take() {
            for y in active.rows() {
                let row = y as usize * width as usize;
                let range = row + active.l as usize..row + active.r as usize;
                for (a, b) in mask[range.clone()].iter_mut().zip(&prev[range]) {
                    *a = ((u16::from(*a) * u16::from(*b) + 127) / 255) as u8;
                }
            }
            self.release(Some(prev));
        }
        // Coverage outside active is zero. Measure only the live portion
        // of this layer, after all intersections and their byte rounding.
        let near = self.region().crop(active.l, active.t, active.r, active.b);
        self.state.clip_bounds = Some(near.tight(&mask, width));
        self.state.clip = Some(Arc::new(mask));
    }

    /// Whether the current target stores straight RGBA bytes.
    fn byte_backed(&self) -> bool {
        self.layers
            .last()
            .is_none_or(|l| matches!(l.data, Buffer::Isolated(..)))
    }

    fn composite(
        &mut self,
        x: u32,
        y: u32,
        p: Element,
        opacity: f64,
        mode: PdfBlendMode,
        source: Source,
    ) {
        let display_mask = self.geometric_glyph || self.type1c_glyph || self.display_text;
        self.composite_pixel((x, y), p, opacity, mode, source, display_mask);
    }

    fn composite_pixel(
        &mut self,
        (x, y): (u32, u32),
        mut p: Element,
        opacity: f64,
        mode: PdfBlendMode,
        source: Source,
        display_mask: bool,
    ) {
        let r = self.region();
        if !r.contains(x, y) {
            return;
        }
        let pi = y as usize * self.width() as usize + x as usize;
        let clip_byte = self.clip_value(x, y, pi);
        let clip = unit(clip_byte);
        let factor = opacity * self.state.soft.as_ref().map_or(1.0, |m| unit(m[pi]));
        if let Source::Path { alpha, coverage } = source {
            // The clip and soft mask each round the coverage to a byte.
            // Only the final multiplication by packed color alpha truncates.
            let mut mask = (u16::from(coverage) * u16::from(clip_byte) + 127) / 255;
            if let Some(soft) = &self.state.soft {
                mask = (mask * u16::from(soft[pi]) + 127) / 255;
            }
            p.alpha = unit((u16::from(alpha) * mask / 255) as u8);
        } else if source == Source::SampledPaint && self.byte_backed() {
            // Keep the product in full precision until the destination
            // packs object alpha, including both mask and clip coverage.
            p.alpha = unit(byte(p.alpha * factor * clip));
        } else if source == Source::Texture && self.byte_backed() {
            // A byte-backed canvas combines mask and clip first, then applies
            // that coverage to the already packed source alpha.
            let coverage = u16::from(byte(clip * factor));
            p.alpha = unit((u16::from(byte(p.alpha)) * coverage / 255) as u8);
        } else if source == Source::Image {
            // Opacity and the soft mask scale the image alpha before the clip.
            let alpha = f64::from(byte(p.alpha * factor));
            p.alpha = (alpha * clip).floor() / 255.0;
        } else {
            if source == Source::Paint && clip < 1.0 && self.layers.is_empty() {
                p.alpha = (p.alpha * clip * 255.0).floor() / 255.0;
            } else {
                p.alpha *= clip;
            }
            p.alpha *= factor;
        }
        p.shape *= clip;
        if self.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0 {
            p.shape *= factor;
        }
        if p.shape <= 0.0 {
            return;
        }
        let space = self.current_space();
        let knockout = self.layers.last().is_some_and(|l| l.knockout);
        let i = r.index(x, y);
        // Once masks and opacity have been applied, a fully opaque shape
        // replaces both the accumulated color and shape, even in knockout
        // groups. Partial opacity and non-Normal blend modes still need old.
        if mode == PdfBlendMode::Normal
            && p.alpha.to_bits() == 1f64.to_bits()
            && p.shape.to_bits() == 1f64.to_bits()
        {
            if let Some(layer) = self.layers.last_mut() {
                layer.set(i, p);
            } else {
                self.write_pixel(pi, p.rgba(space));
            }
            return;
        }
        let old = self
            .layers
            .last()
            .map_or_else(|| self.root_pixel(x, y), |l| l.get(i));
        // The normal byte compositor also applies with a soft mask, when
        // a low work limit selects this scalar path, or on a clipped edge.
        // Compound paints and groups with independent shape retain their
        // unquantized components until after the blend.
        if mode == PdfBlendMode::Normal
            && space == GROUP_RGB
            && old.alpha > 0.
            && old.alpha < 1.
            && matches!(
                source,
                Source::Path { .. } | Source::Texture | Source::Image | Source::SampledPaint
            )
        {
            let dst = match self.layers.last_mut() {
                None if self.bitmap.channels == 4 => {
                    Some(&mut self.bitmap.pixels.as_chunks_mut::<4>().0[pi])
                }
                Some(Layer {
                    data: Buffer::Isolated(bitmap, shape),
                    ..
                }) if shape.is_empty() => Some(&mut bitmap.pixels.as_chunks_mut::<4>().0[i]),
                _ => None,
            };
            if let Some(dst) = dst {
                *dst = packed::translucent(p.rgba(space), *dst);
                return;
            }
        }
        // Normal source-over only needs the accumulated group pixel. The
        // backdrop below a non-isolated group affects the blend function,
        // not the group's source-over alpha or knockout shape.
        if mode != PdfBlendMode::Normal {
            let depth = self.layers.len();
            let base = if let Some(layer) = self.layers.last() {
                if layer.isolated {
                    Element::default()
                } else {
                    self.backdrop(depth - 1, x, y).in_space(
                        if depth == 1 {
                            GROUP_RGB
                        } else {
                            self.layers[depth - 2].space
                        },
                        space,
                    )
                }
            } else {
                old
            };
            let d = if knockout || depth == 0 {
                base
            } else {
                old.over(base, false)
            };
            let packed = self.layers.last().map_or(self.bitmap.channels == 4, |l| {
                matches!(l.data, Buffer::Isolated(..))
            });
            p.mix(d, mode, space, packed);
        }
        let mut out = p.over(old, knockout);
        if self.tile_origin.is_some()
            && display_mask
            && matches!(source, Source::Path { alpha: 255, .. })
            && mode == PdfBlendMode::Normal
            && old.alpha.to_bits() == 1f64.to_bits()
        {
            // On an opaque byte backdrop glyphs and hairlines truncate
            // the two color contributions separately. Keep the lower
            // endpoint so equal colors cannot darken along an edge.
            let a = u32::from(byte(p.alpha));
            for (v, (src, dst)) in out.color.iter_mut().zip(p.color.into_iter().zip(old.color)) {
                let src = u32::from(byte(src));
                let dst = u32::from(byte(dst));
                let sum = ((src * (a + 1)) >> 8) + ((dst * (256 - a)) >> 8);
                *v = unit(sum.max(src.min(dst)) as u8);
            }
        }
        if let Some(layer) = self.layers.last_mut() {
            layer.set(i, out);
        } else if p.alpha > 0.0 {
            self.write_pixel(pi, out.rgba(space));
        }
    }

    fn write_pixel(&mut self, pi: usize, rgba: [u8; 4]) {
        if self.bitmap.channels == 1 {
            let [red, green, blue, _] = rgba.map(u32::from);
            self.bitmap.pixels[pi] = ((77 * red + 150 * green + 29 * blue + 128) >> 8) as u8;
        } else {
            self.bitmap.pixels.as_chunks_mut::<4>().0[pi] = rgba;
        }
    }

    fn sample_cost(interpolate: bool) -> usize {
        if interpolate { 24 } else { 12 }
    }

    fn image_cost(&self, interpolate: bool) -> usize {
        self.blend_cost() + Self::sample_cost(interpolate)
    }

    fn raster_image(
        &mut self,
        src: &Bitmap,
        layer: Option<&PdfImageLayer>,
        inks: Option<&Bitmap>,
        matrix: [f64; 6],
        alpha: f64,
        record: Option<(&crate::render::PageCache, crate::render::ImageKey)>,
    ) -> Result<()> {
        self.run(|c| {
            let interpolate = layer.is_some_and(|l| l.interpolate);
            src.validate()?;
            validate_layer(layer, inks)?;
            if !(0.0..=1.0).contains(&alpha) {
                return Err(Error::argument("Invalid image alpha"));
            }
            let Some(inv) = texture_inverse(matrix)? else {
                return Ok(());
            };
            let space = c.current_space();
            let inks = inks.filter(|_| space == GROUP_CMYK);
            let [ox, oy] = if layer.is_some() {
                c.image_origin.map(f64::from)
            } else {
                [0.; 2]
            };
            let mut local = matrix;
            local[4] -= ox;
            local[5] -= oy;
            let r = c.clipped().transformed_unit(local);
            if r.area() == 0 {
                return Ok(());
            }
            let mut cost = c.image_cost(interpolate) + if inks.is_some() { 40 } else { 0 };
            let mut nested = layer.and_then(|l| l.mask.as_deref());
            while let Some(mask) = nested {
                cost += Self::sample_cost(mask.interpolate);
                nested = mask.mask.as_deref();
            }
            c.charge(r.area().saturating_mul(cost))?;
            // A knockout tracks alpha independently from object shape.
            // Ordinary RGB images composite a quantized source pixel.
            let source = if inks.is_none() && !c.layers.iter().any(|l| l.knockout) {
                Source::Texture
            } else {
                Source::Paint
            };
            if source == Source::Texture
                && let Some(image) = layer
                && c.packed_image(image, r, inv, [ox, oy], alpha, record)?
            {
                return Ok(());
            }
            let flags = c.state.alpha_source;
            let one_texel = src.width == 1
                && src.height == 1
                && inks.is_none()
                && layer.and_then(|l| l.mask.as_deref()).is_none_or(|m| {
                    m.bitmap.width == 1 && m.bitmap.height == 1 && m.mask.is_none()
                })
                && c.can_repeat(r);
            for y in r.rows() {
                c.check()?;
                let repeat = one_texel
                    && r.inside_image(y, inv, [ox, oy])
                    && c.same_backdrop(r, y, c.state.blend);
                for x in r.samples(repeat) {
                    // Accumulate premultiplied samples, including masks, before
                    // converting the resulting source color to the group space.
                    let mut color = [0.0; 4];
                    let mut opacity = 0.0;
                    let mut shape = 0.0;
                    for (dx, dy) in SAMPLES {
                        let (u, v) =
                            apply_matrix(inv, f64::from(x) + ox + dx, f64::from(y) + oy + dy);
                        if !(u.is_finite() && v.is_finite()) {
                            return Err(Error::limit("Affine image sample exceeds precision"));
                        }
                        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                            continue;
                        }
                        let (sample, intrinsic, mask) =
                            sample_layer(src, layer, inks, interpolate, u, v);
                        let weight = intrinsic * mask;
                        for (sum, component) in color.iter_mut().zip(sample) {
                            *sum += component;
                        }
                        opacity += weight;
                        let mut area = if flags & ALPHA_IMAGE_SHAPE != 0 {
                            intrinsic / 255.0
                        } else {
                            1.0
                        };
                        if layer.is_some_and(|l| l.mask_mode == MASK_ALPHA)
                            || flags & ALPHA_CONSTANT_SHAPE != 0
                        {
                            area *= mask;
                        }
                        shape += area;
                    }
                    if shape == 0.0 {
                        continue;
                    }
                    if opacity > 0.0 {
                        // The RGB compositor receives straight byte colours. Native
                        // ink groups retain all four continuous components.
                        color = if inks.is_some() {
                            color.map(|v| v / (255.0 * opacity))
                        } else {
                            color.map(|v| unit((v / opacity + 0.5) as u8))
                        };
                    }
                    let p = Element {
                        color: convert_source(
                            color,
                            if inks.is_some() {
                                GROUP_CMYK
                            } else {
                                GROUP_RGB
                            },
                            space,
                        ),
                        alpha: if source == Source::Texture {
                            unit((opacity * alpha * 0.25 + 0.5) as u8)
                        } else {
                            opacity / (4.0 * 255.0)
                        },
                        shape: shape * 0.25,
                    };
                    let factor = if source == Source::Texture {
                        1.0
                    } else {
                        alpha
                    };
                    c.composite(x, y, p, factor, c.state.blend, source);
                }
                if repeat {
                    c.repeat_row(r, y);
                }
            }
            Ok(())
        })
    }
}

impl PdfDevice for PdfCanvas<'_> {
    fn type1_glyph(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
        simple: bool,
    ) -> Result<()> {
        // Small Type 1 and Type1C masks share cubic subdivision, but
        // Type 1 coverage stays geometric without a display tone curve.
        let [a, b, c, d, ..] = matrix;
        self.type1c_glyph = self.allows_text_mask()
            && b == 0.
            && c == 0.
            && (0.001..=0.016).contains(&a)
            && (0.001..=0.016).contains(&-d)
            && style.flags == DRAW_FILL
            && style.fill & 255 == 255
            && inks.is_none()
            && self.state.blend == PdfBlendMode::Normal;
        let result = self.embedded_glyph(path, matrix, style, inks, simple);
        self.type1c_glyph = false;
        result
    }

    fn overlapping_glyph(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
        simple: bool,
    ) -> Result<()> {
        self.overlap_glyph = true;
        let result = self.embedded_glyph(path, matrix, style, inks, simple);
        self.overlap_glyph = false;
        result
    }

    fn embedded_glyph(
        &mut self,
        path: &BezPath,
        mut matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
        simple: bool,
    ) -> Result<()> {
        let [a, b, c, d, ..] = matrix;
        if b != 0.
            || c != 0.
            || !(0.001..=0.016).contains(&a)
            || !(0.001..=0.016).contains(&-d)
            || style.flags != DRAW_FILL
            || style.fill & 255 != 255
            || inks.is_some()
            || self.state.blend != PdfBlendMode::Normal
            || !self.allows_text_mask()
        {
            return self.glyph_outline(path, matrix, style, inks);
        }
        if simple {
            for pos in &mut matrix[4..] {
                *pos = (*pos * 4. + 0.5).floor() * 0.25;
            }
        }
        self.geometric_glyph = true;
        let result = self.path(path, matrix, style, inks);
        self.geometric_glyph = false;
        result
    }

    fn type1c_glyph(
        &mut self,
        path: &BezPath,
        mut matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
        simple: bool,
    ) -> Result<()> {
        let [a, b, c, d, ..] = matrix;
        if b != 0.0
            || c != 0.0
            || !(0.001..=0.096).contains(&a)
            || !(0.001..=0.096).contains(&-d)
            || style.flags != DRAW_FILL
            || style.fill & 255 != 255
            || inks.is_some()
            || self.state.blend != PdfBlendMode::Normal
            || !self.allows_text_mask()
        {
            return self.glyph_outline(path, matrix, style, inks);
        }
        if simple && a <= 0.016 && -d <= 0.016 {
            for pos in &mut matrix[4..] {
                *pos = (*pos * 4.0 + 0.5).floor() * 0.25;
            }
        }
        self.type1c_glyph = true;
        self.display_text = self.opaque_background;
        let result = self.path(path, matrix, style, inks);
        self.type1c_glyph = false;
        self.display_text = false;
        result
    }

    fn substitute_glyph(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
    ) -> Result<()> {
        self.display_text = self.opaque_background
            && self.tile_origin.is_some()
            && style.flags == DRAW_FILL
            && style.fill & 255 == 255
            && inks.is_none()
            && self.state.blend == PdfBlendMode::Normal;
        // A vector canvas keeps the fractional edges of the original path.
        // Only raster output needs the glyph scan converter as a fallback.
        let result = if self.display_text || !self.raster_text() {
            self.path(path, matrix, style, inks)
        } else {
            self.glyph_outline(path, matrix, style, inks)
        };
        self.display_text = false;
        result
    }

    fn glyph_outline(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
    ) -> Result<()> {
        // Use the scanline rasterizer even for a rectangular contour.
        self.glyph_outline = true;
        let result = self.path(path, matrix, style, inks);
        self.glyph_outline = false;
        result
    }

    fn extent(&self) -> Result<Option<(u32, u32)>> {
        Ok(Some((self.width(), self.height())))
    }

    fn mask_viewport(&self) -> Option<[u32; 4]> {
        let b = self.paint_bounds();
        Some([b.l, b.t, b.r, b.b])
    }

    fn image_space(&self) -> u32 {
        self.current_space()
    }

    fn raster_text(&self) -> bool {
        self.tile_origin.is_some()
    }

    fn accepts_reduced_masks(&self) -> bool {
        self.tile_origin.is_some()
    }

    fn charge_work(&mut self, units: usize) -> Result<()> {
        self.run(|c| c.charge(units))
    }

    fn layer_budget(&self) -> usize {
        self.layer_budget
    }

    fn mask_budget(&self) -> usize {
        self.mask_budget
    }

    fn state(&mut self, event: PdfDrawState) -> Result<()> {
        match event {
            PdfDrawState::Save => self.run(|c| {
                if c.stack.len() >= 160 {
                    return Err(Error::limit("Canvas state stack limit exceeded"));
                }
                c.stack.push(c.state.clone());
                Ok(())
            }),
            PdfDrawState::Restore => self.run(|c| {
                if c.stack.len() <= c.layers.last().map_or(0, |l| l.depth) {
                    return Err(Error::argument("Canvas state underflow"));
                }
                let s = c.stack.pop().unwrap();
                c.replace_state(s);
                Ok(())
            }),
            PdfDrawState::BeginClip => self.run(|c| {
                if c.unions.len() >= 160 {
                    return Err(Error::limit("Clip nesting limit exceeded"));
                }
                c.unions.push(Vec::new());
                Ok(())
            }),
            PdfDrawState::EndClip => self.run(|c| {
                if c.unions.len() <= c.layers.last().map_or(0, |l| l.clip_depth) {
                    return Err(Error::argument("Clip stack underflow"));
                }
                let m = c.unions.pop().unwrap();
                if !m.is_empty() {
                    c.intersect(m, Bounds::full(c.width(), c.height()));
                }
                Ok(())
            }),
        }
    }

    fn blend(&mut self, mode: PdfBlendMode) -> Result<()> {
        self.run(|c| {
            c.state.blend = mode;
            Ok(())
        })
    }

    fn alpha_source(&mut self, flags: u32) -> Result<()> {
        self.run(|c| {
            if flags & !(ALPHA_CONSTANT_SHAPE | ALPHA_IMAGE_SHAPE) != 0 {
                return Err(Error::argument("Invalid alpha source flags"));
            }
            c.state.alpha_source = flags;
            Ok(())
        })
    }

    fn soft_mask(&mut self, mask: Option<&[u8]>, width: u32, height: u32) -> Result<()> {
        self.install_soft_mask(mask.map(Cow::Borrowed), width, height)
    }

    fn begin_group(&mut self, opacity: f64, mode: PdfBlendMode, flags: u32) -> Result<()> {
        self.run(|c| {
            let spaces = flags & (GROUP_RGB | GROUP_CMYK | GROUP_GRAY);
            let isolated = flags & GROUP_ISOLATED != 0;
            let knockout = flags & GROUP_KNOCKOUT != 0;
            if !(0.0..=1.0).contains(&opacity)
                || flags & !(GROUP_ISOLATED | GROUP_KNOCKOUT | GROUP_RGB | GROUP_CMYK | GROUP_GRAY)
                    != 0
                || spaces.count_ones() > 1
            {
                return Err(Error::argument("Invalid group opacity or flags"));
            }
            if !isolated && spaces == GROUP_RGB && c.current_space() == GROUP_CMYK {
                return Err(Error::unsupported("RGB over DeviceCMYK requires isolation"));
            }
            if c.layers.len() >= 32 {
                return Err(Error::limit("Canvas group depth exceeds 32"));
            }
            let space = if spaces == 0 {
                c.current_space()
            } else {
                spaces
            };
            if space == GROUP_CMYK {
                display::prepare(c.control)?;
            }
            let region = c.clipped();
            let n = region.area().max(1);
            let nested = c.layers.iter().any(|l| l.knockout);
            // Fixed-page rendering consumes the inks directly. Only public
            // canvases must also account for a live composited RGB preview.
            // Match the native group budget, including ancestor shape masks.
            let inks = space == GROUP_CMYK;
            let state = !isolated || knockout || nested || inks;
            // Children of a knockout group see its initial backdrop.
            // A transparent backdrop still needs its own state, while a
            // non-transparent one skips the parent's accumulated colours.
            let parent = c.layers.last();
            let transparent_backdrop =
                isolated || parent.is_some_and(|l| l.knockout && l.transparent_backdrop);
            let composite_depth = if !state {
                0
            } else if isolated {
                1
            } else {
                parent.map_or(1, |l| {
                    l.composite_depth + usize::from(!l.knockout || transparent_backdrop)
                })
            };
            let preview = state && (!inks || c.tile_origin.is_none());
            let bytes = n
                * (4 + usize::from(preview) * size_of::<[f32; 5]>()
                    + usize::from(inks) * size_of::<[f32; 6]>()
                    + usize::from(nested) * size_of::<f32>());
            if bytes > c.layer_budget.saturating_sub(c.layer_bytes) {
                return Err(Error::limit("Group depth/byte budget exceeded"));
            }
            // Reuse the page only for a full-size isolated RGB group.
            // Other groups and fractional page clips need a real backdrop.
            let use_page = c.layers.is_empty()
                && c.paper.is_some()
                && isolated
                && !knockout
                && space == GROUP_RGB
                && mode == PdfBlendMode::Normal
                && opacity.to_bits() == 1_f64.to_bits()
                && c.state.clip.is_none()
                && c.state.span.is_none()
                && c.state.soft.is_none();
            if c.layers.is_empty() && !use_page {
                c.fill_paper();
            }
            let data = if use_page {
                // The isolated group cannot read its parent. Keep the
                // original dimensions for viewport and budget queries.
                let bitmap = Bitmap {
                    pixels: std::mem::take(&mut c.bitmap.pixels),
                    ..c.bitmap
                };
                Buffer::Isolated(bitmap, Vec::new())
            } else if space == GROUP_CMYK {
                Buffer::Inks(vec![[0.0; 6]; n])
            } else if c.mask_viewport.is_some()
                && c.control.is_none()
                && c.layers.is_empty()
                && !isolated
                && !knockout
                && space == GROUP_RGB
                && region.width() as usize * 4 >= size_of::<MaskRow>()
            {
                // The charged RGBA allowance also covers these rows
                // while materializing a full float buffer if needed.
                Buffer::Mask(vec![MaskRow::default(); region.height() as usize])
            } else if !isolated || knockout {
                Buffer::Rgb(vec![[0.0; 5]; n])
            } else {
                let bitmap = Bitmap::new(
                    region.width().max(1),
                    region.height().max(1),
                    PixelFormat::Rgba8,
                )?;
                Buffer::Isolated(bitmap, vec![0.0; if nested { n } else { 0 }])
            };
            if !isolated {
                c.charge(region.area())?;
            }
            c.layer_bytes += bytes;
            c.layers.push(Layer {
                region,
                data,
                space,
                isolated,
                knockout,
                composite_depth,
                transparent_backdrop,
                opacity,
                mode,
                saved: std::mem::take(&mut c.state),
                depth: c.stack.len(),
                clip_depth: c.unions.len(),
                bytes,
            });
            Ok(())
        })
    }

    fn end_layer(&mut self, commit: bool) -> Result<()> {
        let Some(layer) = self.layers.pop() else {
            return self.run(|_| Err(Error::argument("No active layer")));
        };
        self.layer_bytes -= layer.bytes;
        let balanced = self.stack.len() == layer.depth && self.unions.len() == layer.clip_depth;
        while self.stack.len() > layer.depth {
            let s = self.stack.pop().unwrap();
            self.release_span(s.span);
            self.release(s.clip);
        }
        self.spare.extend(
            self.unions
                .drain(layer.clip_depth..)
                .filter(|m| !m.is_empty()),
        );
        self.replace_state(layer.saved.clone());
        self.run(|c| {
            if commit && !balanced {
                return Err(Error::argument("Unbalanced state at group commit"));
            }
            if c.layers.is_empty()
                && let Some(paper) = c.paper.take()
            {
                let Buffer::Isolated(bitmap, _) = layer.data else {
                    return Err(Error::argument("Missing isolated page buffer"));
                };
                c.bitmap = bitmap;
                if commit {
                    let active = packed::finish_page(&mut c.bitmap, paper);
                    c.charge(active * 2)?;
                } else {
                    c.bitmap.pixels.as_chunks_mut::<4>().0.fill(paper);
                }
                return Ok(());
            }
            if !commit {
                return Ok(());
            }
            let r = layer.region;
            let dest = c.current_space();
            let cost = 2 + display::commit_work(layer.space, dest);
            if c.packed_group(&layer, cost)? {
                return Ok(());
            }
            let image = layer.isolated && layer.space != GROUP_CMYK && c.byte_backed();
            let source = if image { Source::Image } else { Source::Group };
            let spans = c.can_repeat(r)
                && layer.space == GROUP_RGB
                && r.area().saturating_mul(cost) <= c.work_budget.saturating_sub(c.work);
            for y in r.rows() {
                c.check()?;
                let repeat = spans && layer.uniform_row(r, y) && c.same_backdrop(r, y, layer.mode);
                for x in r.samples(repeat) {
                    let mut p = layer.get(r.index(x, y));
                    if p.shape > 0.0 {
                        c.charge(if repeat {
                            cost * r.width() as usize
                        } else {
                            cost
                        })?;
                        // Isolated RGB groups are passed to the parent as a
                        // straight RGBA bitmap. A knockout keeps a float
                        // buffer while painting, so pack its colour and alpha
                        // here, before applying the parent's opacity. Keep
                        // shape independent for a nested knockout.
                        if layer.isolated && layer.knockout && layer.space == GROUP_RGB {
                            let rgba = p.rgba(GROUP_RGB);
                            p.color = rgb(rgba);
                            p.alpha = unit(rgba[3]);
                        }
                        p.color = convert_source(p.color, layer.space, dest);
                        c.composite(x, y, p, layer.opacity, layer.mode, source);
                    }
                }
                if repeat {
                    c.repeat_row(r, y);
                }
            }
            Ok(())
        })
    }

    fn clip(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        rule: PdfFillRule,
        accumulate: bool,
    ) -> Result<()> {
        self.run(|c| {
            let bounds = Bounds::full(c.width(), c.height());
            c.charge(path.elements().len().saturating_mul(8))?;
            let (cov, active) = if let Some(rect) = ClipRect::from_path(path, matrix) {
                if !accumulate && rect.spans(c.width()) && c.state.clip.is_none() {
                    c.apply_viewport(rect);
                    return Ok(());
                }
                let active = bounds.crop(
                    rect.left.floor() as u32,
                    rect.top.floor() as u32,
                    rect.right.ceil() as u32,
                    rect.bottom.ceil() as u32,
                );
                if !accumulate && active.area() < bounds.area() {
                    // A proper subset cannot be an all-opaque viewport.
                    // Fill a reusable mask directly, avoiding a second
                    // page-sized temporary for each small form or group.
                    let mut mask = c.new_mask(None)?;
                    rect.fill(&mut mask, bounds, active);
                    c.intersect(mask, active);
                    return Ok(());
                }
                let mut data = vec![0; bounds.area()];
                rect.fill(&mut data, bounds, active);
                (data, active)
            } else {
                // Coverage is only rasterized where the path can reach.
                let near = bounds.around(path, matrix);
                let cov = raster::fill(near, path, matrix, rule)?;
                if near.area() == bounds.area() {
                    (cov, near)
                } else {
                    let mut data = if accumulate {
                        vec![0; bounds.area()]
                    } else {
                        c.new_mask(None)?
                    };
                    if near.area() > 0 {
                        for (y, row) in near.rows().zip(cov.chunks(near.width() as usize)) {
                            let at = bounds.index(near.l, y);
                            data[at..at + row.len()].copy_from_slice(row);
                        }
                    }
                    if !accumulate {
                        c.intersect(data, near);
                        return Ok(());
                    }
                    (data, near)
                }
            };
            if accumulate {
                if c.unions.len() <= c.layers.last().map_or(0, |l| l.clip_depth) {
                    return Err(Error::argument("Missing clip union"));
                }
                if c.unions.last().is_some_and(Vec::is_empty) {
                    let m = c.new_mask(None)?;
                    *c.unions.last_mut().unwrap() = m;
                }
                c.charge(bounds.area())?;
                for (a, b) in c.unions.last_mut().unwrap().iter_mut().zip(cov) {
                    *a = 255 - (((255 - u16::from(*a)) * (255 - u16::from(b)) + 127) / 255) as u8;
                }
            } else if !cov.iter().all(|&x| x == 255) {
                let m = c.new_mask(Some(cov))?;
                c.intersect(m, active);
            }
            Ok(())
        })
    }

    fn path(
        &mut self,
        path: &BezPath,
        matrix: [f64; 6],
        style: &PdfPathStyle,
        inks: Option<([f64; 4], [f64; 4])>,
    ) -> Result<()> {
        self.run(|c| {
            if style.flags & !(DRAW_FILL | DRAW_STROKE) != 0
                || inks
                    .iter()
                    .flat_map(|(a, b)| a.iter().chain(b.iter()))
                    .any(|v| !(0.0..=1.0).contains(v))
            {
                return Err(Error::argument("Invalid path style or inks"));
            }
            if inks.is_some() {
                display::prepare(c.control)?;
            }
            if path.elements().is_empty() || style.flags == 0 {
                return Ok(());
            }
            c.charge(path.elements().len().saturating_mul(8))?;
            let outline = (style.flags & DRAW_STROKE != 0)
                .then(|| raster::stroke_outline(path, matrix, style))
                .transpose()?;
            let clip = c.region();
            // Wu samples use the centre of the first and last major-axis
            // pixels, including partial spans. Their adjacent minor-axis
            // pixel can lie outside the geometric stroke's control box.
            let use_hairline = c.tile_origin.is_some()
                && style.stroke_matrix.is_some()
                && style.flags == DRAW_STROKE
                && style.line.width == 0.0
                && style.dashes.is_empty()
                && inks.is_none()
                && style.stroke & 255 == 255
                && c.bitmap.channels == 4
                && c.state.blend == PdfBlendMode::Normal
                && c.allows_text_mask()
                && c.state.alpha_source & ALPHA_CONSTANT_SHAPE == 0;
            if use_hairline && outline.as_ref().is_some_and(|p| !p.elements().is_empty()) {
                let color = rgb(style.stroke.to_be_bytes());
                if raster::hairline(clip, path, matrix, style, |step| {
                    match step {
                        raster::HairlineStep::Span(count) => {
                            c.check()?;
                            c.charge(count * 8)?;
                        }
                        raster::HairlineStep::Pixel(x, y, coverage) => {
                            let alpha = unit(coverage);
                            c.composite_pixel(
                                (x, y),
                                Element {
                                    color,
                                    alpha,
                                    shape: alpha,
                                },
                                1.,
                                PdfBlendMode::Normal,
                                Source::Path {
                                    alpha: 255,
                                    coverage,
                                },
                                true,
                            );
                        }
                    }
                    Ok(())
                })? {
                    return Ok(());
                }
            }
            let inner = (style.flags & DRAW_FILL != 0).then(|| clip.around(path, matrix));
            let outer = outline.as_ref().map(|p| clip.around(p, IDENTITY));
            let r = match (inner, outer) {
                (Some(a), Some(b)) => a.union(b),
                (a, b) => a.or(b).unwrap_or_default(),
            };
            c.charge(r.area().saturating_mul(4 + c.blend_cost()))?;
            if r.area() == 0 {
                return Ok(());
            }
            if style.flags == DRAW_FILL | DRAW_STROKE && 2 * r.area() > c.mask_budget {
                return Err(Error::limit("Compound path exceeds mask budget"));
            }
            let mut fill = (style.flags & DRAW_FILL != 0)
                .then(|| {
                    use raster::GlyphKind;
                    let kind = if c.type1c_glyph {
                        GlyphKind::Type1C
                    } else if c.geometric_glyph && c.overlap_glyph {
                        c.charge(r.area().saturating_mul(16))?;
                        GlyphKind::Overlapping
                    } else if c.geometric_glyph && c.raster_text() {
                        GlyphKind::TrueType
                    } else if c.geometric_glyph || c.display_text {
                        GlyphKind::Smooth
                    } else if c.glyph_outline {
                        return raster::fill_glyph_outline(r, path, matrix, style.rule);
                    } else {
                        return raster::fill(r, path, matrix, style.rule);
                    };
                    c.glyph_masks.coverage(kind, r, path, matrix, style.rule)
                })
                .transpose()?;
            if c.display_text
                && let Some(mask) = &mut fill
            {
                let curve = display_curve(style.fill);
                for value in mask {
                    *value = curve[usize::from(*value)];
                }
            }
            let stroke = outline
                .map(|p| {
                    if style.flags == DRAW_STROKE
                        && style.stroke & 255 != 0
                        && inks.is_none()
                        && c.state.blend == PdfBlendMode::Normal
                        && c.allows_text_mask()
                        && !use_hairline
                        && c.control.is_none_or(|ctx| ctx.cancelled.is_none())
                    {
                        return c.stroke_masks.coverage(r, path, matrix, style, &p);
                    }
                    raster::fill_stroke(r, &p, PdfFillRule::NonZero)
                })
                .transpose()?;
            let colors = [style.fill, style.stroke].map(u32::to_be_bytes);
            if inks.is_none() {
                let painted = match (&fill, &stroke) {
                    (Some(mask), None) => c.packed_path(r, mask, colors[0], true)?,
                    (None, Some(mask)) => c.packed_path(r, mask, colors[1], false)?,
                    (Some(fill), Some(stroke)) => c.packed_compound(r, fill, stroke, colors)?,
                    (None, None) => false,
                };
                if painted {
                    return Ok(());
                }
            }
            let [fc, sc] = inks
                .map_or_else(|| colors.map(rgb), |(f, s)| [f, s])
                .map(|v| {
                    convert_space(
                        v,
                        if inks.is_some() {
                            GROUP_CMYK
                        } else {
                            GROUP_RGB
                        },
                        c.current_space(),
                    )
                });
            let [fa, sa] = colors.map(|v| unit(v[3]));
            // Opaque fills replace what lies below them without compositing
            // where they and the clip cover whole pixels.
            if let (Some(cov), None) = (&fill, &stroke)
                && c.bitmap.channels == 4
                && colors[0][3] == 255
                && c.state.blend == PdfBlendMode::Normal
                && c.state.soft.is_none()
            {
                let solid = Element {
                    color: fc,
                    alpha: 1.0,
                    shape: 1.0,
                };
                let rgba = solid.rgba(GROUP_RGB);
                let region = c.region();
                let clipped = c.state.clip.is_some() || c.state.span.is_some();
                for y in r.rows() {
                    c.check()?;
                    for x in r.columns() {
                        let v = cov[r.index(x, y)];
                        if v == 0 {
                            continue;
                        }
                        let pi = y as usize * c.width() as usize + x as usize;
                        if v == 255 && (!clipped || c.clip_value(x, y, pi) == 255) {
                            match c.layers.last_mut() {
                                Some(layer) => layer.set(region.index(x, y), solid),
                                None => c.bitmap.pixels[pi * 4..pi * 4 + 4].copy_from_slice(&rgba),
                            }
                            continue;
                        }
                        let p = Element {
                            alpha: unit(v),
                            shape: unit(v),
                            ..solid
                        };
                        let source = Source::Path {
                            alpha: 255,
                            coverage: v,
                        };
                        c.composite(x, y, p, 1.0, PdfBlendMode::Normal, source);
                    }
                }
                return Ok(());
            }
            let ais = c.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0;
            let compound = fill.is_some() && stroke.is_some();
            let keep_zero_shape =
                colors[0][3] == 0 && colors[1][3] == 0 && c.layers.iter().any(|l| l.knockout);
            let source_pixel = |pair: [u8; 2]| {
                let [mut f, mut s] = pair.map(unit);
                if compound && !keep_zero_shape {
                    if colors[0][3] == 0 {
                        f = 0.0;
                    }
                    if colors[1][3] == 0 {
                        s = 0.0;
                    }
                }
                let a = Element {
                    color: fc,
                    alpha: f * fa,
                    shape: if ais { f * fa } else { f },
                };
                let b = Element {
                    color: sc,
                    alpha: s * sa,
                    shape: if ais { s * sa } else { s },
                };
                b.over(a, true)
            };
            let packed = match (&fill, &stroke) {
                (Some(mask), None) if c.byte_backed() => Some((mask, colors[0][3])),
                (None, Some(mask)) if c.byte_backed() => Some((mask, colors[1][3])),
                _ => None,
            };
            let spans = c.can_repeat(r);
            let coverage = |i: usize| {
                [
                    fill.as_ref().map_or(0, |v| v[i]),
                    stroke.as_ref().map_or(0, |v| v[i]),
                ]
            };
            for y in r.rows() {
                c.check()?;
                let mut x = r.l;
                while x < r.r {
                    let start = x;
                    let i = r.index(x, y);
                    let pair = coverage(i);
                    x += 1;
                    if spans {
                        while x < r.r && coverage(i + (x - start) as usize) == pair {
                            x += 1;
                        }
                    }
                    if pair == [0, 0] {
                        continue;
                    }
                    let source = packed.map_or(Source::Paint, |(mask, alpha)| Source::Path {
                        alpha,
                        coverage: mask[i],
                    });
                    let span = Bounds {
                        l: start,
                        r: x,
                        ..r
                    };
                    let repeat = span.width() >= 8 && c.same_backdrop(span, y, c.state.blend);
                    let pixel = source_pixel(pair);
                    for col in span.samples(repeat) {
                        c.composite(col, y, pixel, 1.0, c.state.blend, source);
                    }
                    if repeat {
                        c.repeat_row(span, y);
                    }
                }
            }
            Ok(())
        })
    }

    fn image(
        &mut self,
        layer: &PdfImageLayer,
        inks: Option<&Bitmap>,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        self.raster_image(&layer.bitmap, Some(layer), inks, matrix, alpha, None)
    }

    fn shading(&mut self, bitmap: &Bitmap, matrix: [f64; 6]) -> Result<()> {
        self.raster_image(bitmap, None, None, matrix, 1.0, None)
    }

    fn paint(
        &mut self,
        source: &mut dyn PdfPaintSource,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        self.run(|c| {
            if !(0.0..=1.0).contains(&alpha) {
                return Err(Error::argument("Invalid paint alpha"));
            }
            let Some(inv) = inverse_matrix(matrix)? else {
                return Ok(());
            };
            let r = c.paint_bounds();
            let space = c.current_space();
            let phase = c
                .tile_origin
                .filter(|_| space == GROUP_RGB && source.dither(inv));
            let [uniform_rows, uniform_columns] = source.constant_axes(inv, space);
            let reuse = uniform_rows
                .or(uniform_columns)
                .map_or_else(Bounds::default, |limit| r.within_scale(inv, limit));
            let mut grid = PaintGrid {
                source,
                inv,
                phase,
                space,
            };
            let cost = 48 + c.blend_cost();
            let clipped = c.state.clip.is_some() || c.state.span.is_some();
            // Splitting a ramp into a uniform rectangle and its edges may
            // change callback order or the point of a work-limit failure.
            let entire = reuse.area() == r.area();
            let can_split = c.control.is_none()
                && r.area().saturating_mul(cost + usize::from(clipped))
                    <= c.work_budget.saturating_sub(c.work);
            let ramp = uniform_rows.is_some() && reuse.area() != 0 && (entire || can_split);
            // Outside the exact rectangle, normalization may shift a
            // component across a rounding boundary. Widen the fast path
            // one row at a time, only when every Bayer phase is stable.
            let bound = if ramp && reuse.width() < r.width() && space == GROUP_RGB {
                grid.source.rgb_row_bound(inv).and_then(|(limit, error)| {
                    (error.is_finite()
                        && error > 0.
                        && r.within_scale(inv, limit).area() == r.area())
                    .then_some(error)
                })
            } else {
                None
            };
            let packed = ramp && bound.is_none() && c.packed_ramp(&mut grid, reuse, alpha)?;
            if packed && entire {
                return Ok(());
            }
            // Cache only the first visible sample in each column, keeping
            // scratch storage bounded even on extremely wide pages.
            let mut columns = if uniform_columns.is_some() && r.width() <= 8192 {
                vec![None; r.width() as usize]
            } else {
                Vec::new()
            };
            for y in r.rows() {
                let mut row = None;
                c.check()?;
                let done = if !reuse.rows().contains(&y) {
                    r.l..r.l
                } else if packed {
                    reuse.columns()
                } else if let Some(error) = bound {
                    let sample = grid.filtered(reuse.l, y)?;
                    let span = if grid.stable_row(sample, error) {
                        r
                    } else {
                        reuse
                    };
                    let line = Bounds {
                        t: y,
                        b: y + 1,
                        ..span
                    };
                    if c.packed_ramp(&mut grid, line, alpha)? {
                        line.columns()
                    } else {
                        r.l..r.l
                    }
                } else {
                    r.l..r.l
                };
                if done.len() == r.width() as usize {
                    continue;
                }
                if clipped {
                    c.charge(r.width() as usize - done.len())?;
                }
                for x in (r.l..done.start).chain(done.end..r.r) {
                    let idx = y as usize * c.width() as usize + x as usize;
                    if c.clip_value(x, y, idx) == 0 {
                        continue;
                    }
                    c.charge(cost)?;
                    let slot = if !reuse.contains(x, y) {
                        None
                    } else if uniform_rows.is_some() {
                        Some(&mut row)
                    } else {
                        columns.get_mut((x - r.l) as usize)
                    };
                    let p = if let Some(slot) = slot {
                        if let Some(sample) = *slot {
                            sample
                        } else {
                            let sample = grid.filtered(x, y)?;
                            *slot = Some(sample);
                            sample
                        }
                    } else {
                        grid.filtered(x, y)?
                    };
                    let p = grid.quantize(p, x, y);
                    c.composite(x, y, p, alpha, c.state.blend, Source::SampledPaint);
                }
            }
            Ok(())
        })
    }
}

#[cfg(all(test, any(feature = "icc", feature = "portable-icc")))]
mod icc_tests {
    use super::super::profile::{IccProfile, Intent};
    use super::*;
    use exreader_core::error::Status;
    use hayro_interpret::kurbo::{Rect, Shape};

    const BASE: Color = [0.2, 0.4, 0.6, 0.1];

    fn profile() -> IccProfile {
        IccProfile::default_cmyk(None).unwrap()
    }
    fn canvas(background: u32, work_budget: usize) -> PdfCanvas<'static> {
        let config = PdfCanvasConfig {
            width: 8,
            height: 8,
            channels: 4,
            background,
            mask_budget: 0,
            layer_budget: 0,
            work_budget,
        };
        PdfCanvas::create(&config, None).unwrap()
    }
    fn fill(c: &mut PdfCanvas<'_>, color: u32, inks: Option<Color>) {
        let path = Rect::new(0.0, 0.0, 8.0, 8.0).to_path(0.1);
        let style = PdfPathStyle {
            fill: color,
            ..PdfPathStyle::default()
        };
        c.path(&path, IDENTITY, &style, inks.map(|v| (v, v)))
            .unwrap();
    }
    fn check(c: PdfCanvas<'_>, inks: Color) {
        let rgb = profile().to_rgb(&inks, Intent::RelativeColorimetric);
        let want = rgb.unwrap().map(byte);
        let px = c.take().unwrap().pixel_rgba(4, 4).unwrap();
        assert!(
            px.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1) && px[3] == 255,
            "{px:?} != {want:?}"
        );
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn conversions_use_the_default_profile() {
        let rgb = profile()
            .to_rgb(&BASE, Intent::RelativeColorimetric)
            .unwrap();
        let [r, g, b] = rgb;
        assert_eq!(cmyk_to_rgb(BASE), rgb);
        assert_eq!(convert_space(BASE, GROUP_CMYK, GROUP_RGB), [r, g, b, 0.0]);
        let gray = rgb_to_gray_srgb(rgb);
        assert_eq!(
            convert_space(BASE, GROUP_CMYK, GROUP_GRAY),
            [gray, gray, gray, 0.0]
        );
        let inks = profile().from_rgb(rgb).unwrap();
        for from in [GROUP_RGB, GROUP_GRAY] {
            assert_eq!(convert_space([r, g, b, 0.0], from, GROUP_CMYK), inks);
        }
    }

    #[test]
    fn groups_exchange_inks_with_rgb_surfaces() {
        // A non-isolated ink group reads its RGB backdrop as inks.
        let mut c = canvas(0x3366_99ff, 0);
        c.begin_group(1.0, PdfBlendMode::Normal, GROUP_CMYK)
            .unwrap();
        c.blend(PdfBlendMode::Multiply).unwrap();
        fill(&mut c, 0xff, Some(BASE));
        c.end_layer(true).unwrap();
        let back = profile().from_rgb([0.2, 0.4, 0.6]).unwrap();
        check(
            c,
            std::array::from_fn(|i| back[i] + BASE[i] - back[i] * BASE[i]),
        );

        // Byte-backed and tracked RGB children commit their finished color.
        for knockout in [0, GROUP_KNOCKOUT] {
            let mut c = canvas(u32::MAX, 0);
            c.begin_group(1.0, PdfBlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
                .unwrap();
            fill(&mut c, 0xff, Some(BASE));
            c.begin_group(
                0.2,
                PdfBlendMode::Normal,
                GROUP_ISOLATED | GROUP_RGB | knockout,
            )
            .unwrap();
            fill(&mut c, 0x3366_99ff, None);
            c.end_layer(true).unwrap();
            c.end_layer(true).unwrap();
            check(c, std::array::from_fn(|i| BASE[i] * 0.8 + back[i] * 0.2));
        }
    }

    #[test]
    fn isolated_ink_group_restarts_backdrop_work() {
        let mut c = canvas(u32::MAX, 0);
        let normal = PdfBlendMode::Normal;
        c.begin_group(1., normal, GROUP_ISOLATED | GROUP_RGB)
            .unwrap();
        assert_eq!(c.blend_cost(), 0);
        c.begin_group(1., normal, GROUP_ISOLATED | GROUP_CMYK)
            .unwrap();
        assert_eq!(c.blend_cost(), 24);
        c.begin_group(1., normal, GROUP_CMYK).unwrap();
        assert_eq!(c.blend_cost(), 28);
        c.begin_group(1., normal, GROUP_ISOLATED | GROUP_CMYK)
            .unwrap();
        assert_eq!(c.blend_cost(), 24);
        c.end_layer(true).unwrap();
        assert_eq!(c.blend_cost(), 28);
        c.end_layer(true).unwrap();
        c.end_layer(true).unwrap();
        assert_eq!(c.blend_cost(), 0);
        c.end_layer(true).unwrap();
        c.take().unwrap();
    }

    #[test]
    fn converted_commit_is_charged() {
        let mut c = canvas(u32::MAX, 64 * 66);
        c.begin_group(1.0, PdfBlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
            .unwrap();
        fill(&mut c, 0xff, Some(BASE));
        assert_eq!(c.end_layer(true).unwrap_err().status, Status::Limit);
        assert_eq!(c.take().unwrap_err().status, Status::Limit);
    }
}
