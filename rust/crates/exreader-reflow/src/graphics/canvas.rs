// Affine coefficients and color channels use their conventional symbols.
#![allow(clippy::many_single_char_names)]
// SPDX-License-Identifier: MIT
use super::display;
use super::raster::{
    Bounds, ClipRect, coverage, drawing_region, fill_coverage, geometry, inverse, sample_layer,
    validate_layer,
};
use super::*;
use exreader_core::bitmap::{compound_rgba, rgba_source_over};
use std::sync::Arc;

/// Internal hint: keep the parent's full buffer instead of cropping to the clip.
pub const GROUP_WHOLE_BUFFER: u32 = 0x80;
/// Internal flag: composite painted colors in DeviceGray luminance.
pub const GROUP_GRAY: u32 = 0x100;
/// Select DeviceCMYK for group compositing.
pub const GROUP_CMYK: u32 = 0x200;
/// Select DeviceRGB for group compositing.
pub const GROUP_RGB: u32 = 0x400;
/// Apply constant alpha and the soft mask to shape.
pub const ALPHA_CONSTANT_SHAPE: u32 = 1;
/// Treat image alpha as shape.
pub const ALPHA_IMAGE_SHAPE: u32 = 2;

type Color = [f64; 4];
const SAMPLES: [(f64, f64); 4] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];

fn unit(v: u8) -> f64 {
    f64::from(v) / 255.0
}
fn byte(v: f64) -> u8 {
    (v.clamp(0., 1.) * 255.).round() as u8
}
fn rgb([r, g, b, _]: [u8; 4]) -> Color {
    [unit(r), unit(g), unit(b), 0.]
}
fn gray_srgb([r, g, b]: [u8; 3]) -> u8 {
    if r == g && g == b {
        return r;
    }
    let linear = |v: u8| {
        let c = f64::from(v) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let y = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    let s = if y <= 0.003_130_8 {
        12.92 * y
    } else {
        1.055 * y.powf(1.0 / 2.4) - 0.055
    };
    byte(s)
}
fn gray_color(c: Color) -> Color {
    let g = unit(gray_srgb([byte(c[0]), byte(c[1]), byte(c[2])]));
    [g, g, g, 0.]
}
/// Convert between RGB-like (RGB/Gray) and CMYK spaces without reducing a
/// non-isolated DeviceGray group's RGB parent backdrop.
fn convert_backdrop(c: Color, from: u32, to: u32) -> Color {
    let from_cmyk = from == GROUP_CMYK;
    let to_cmyk = to == GROUP_CMYK;
    if from_cmyk == to_cmyk {
        return c;
    }
    if !to_cmyk {
        let [r, g, b] = display::cmyk_to_rgb(c);
        return [r, g, b, 0.];
    }
    display::cmyk_from_rgb([c[0], c[1], c[2]])
}
fn convert(c: Color, from: u32, to: u32) -> Color {
    if from == to {
        return c;
    }
    if to == GROUP_GRAY {
        let rgb = if from == GROUP_CMYK {
            let [r, g, b] = display::cmyk_to_rgb(c);
            [r, g, b, 0.]
        } else {
            c
        };
        return gray_color(rgb);
    }
    convert_backdrop(c, from, to)
}
/// Convert the finished color of an image or group before blending it.
fn convert_source(c: Color, from: u32, to: u32) -> Color {
    if to == GROUP_GRAY {
        let rgb = if from == GROUP_CMYK {
            let [r, g, b] = display::cmyk_to_rgb(c);
            [r, g, b, 0.]
        } else {
            c
        };
        return gray_color(rgb);
    }
    if from != GROUP_CMYK && to == GROUP_CMYK {
        display::cmyk_from_rgb(display::paint_rgb([c[0], c[1], c[2]]))
    } else {
        convert_backdrop(c, from, to)
    }
}
fn blend(d: Color, s: Color, mode: BlendMode, space: u32) -> Color {
    if mode == BlendMode::Normal {
        return s;
    }
    let additive = |c: Color| {
        if space == GROUP_CMYK {
            c.map(|v| 1. - v)
        } else {
            c
        }
    };
    let d = additive(d);
    let s = additive(s);
    let [r, g, b] = blend_rgb([d[0], d[1], d[2]], [s[0], s[1], s[2]], mode);
    let k = if space == GROUP_CMYK {
        match mode {
            BlendMode::Hue | BlendMode::Saturation | BlendMode::Color => d[3],
            BlendMode::Luminosity => s[3],
            _ => blend_rgb([d[3]; 3], [s[3]; 3], mode)[0],
        }
    } else {
        0.
    };
    additive([r, g, b, k])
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
            shape: 1.,
        }
    }
    fn in_space(mut self, from: u32, to: u32) -> Self {
        self.color = convert(self.color, from, to);
        self
    }
    fn in_backdrop_space(mut self, from: u32, to: u32) -> Self {
        self.color = convert_backdrop(self.color, from, to);
        self
    }
    fn over(self, old: Self, knockout: bool) -> Self {
        let retained = old.alpha * (1. - if knockout { self.shape } else { self.alpha });
        let alpha = self.alpha + retained;
        let color = if alpha > 0. {
            std::array::from_fn(|i| (self.color[i] * self.alpha + old.color[i] * retained) / alpha)
        } else {
            [0.; 4]
        };
        Self {
            color,
            alpha,
            shape: self.shape + old.shape * (1. - self.shape),
        }
    }
    fn mix(&mut self, d: Self, mode: BlendMode, space: u32, packed: bool) {
        // Only an opaque byte-backed canvas uses the symmetric 8-bit
        // Exclusion product. Group buffers keep the floating-point result.
        let b = if mode == BlendMode::Exclusion && d.alpha >= 1.0 && self.alpha >= 1.0 && packed {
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
        let [r, g, b, _] = convert_backdrop(self.color, space, GROUP_RGB).map(byte);
        [r, g, b, byte(self.alpha)]
    }
}

struct RegionMask {
    region: Bounds,
    dirty: Bounds,
    data: Vec<u8>,
}
impl RegionMask {
    fn at(&self, x: u32, y: u32) -> u8 {
        if self.dirty.contains(x, y) {
            self.data[self.region.index(x, y)]
        } else {
            0
        }
    }
}

struct SoftMask {
    region: Bounds,
    data: Vec<u8>,
}
impl SoftMask {
    fn at(&self, x: u32, y: u32) -> u8 {
        if self.region.contains(x, y) {
            self.data[self.region.index(x, y)]
        } else {
            0
        }
    }
}

// A full-width rectangular viewport has at most three non-empty row
// templates. Save/restore shares them independently of the dense mask pool.
struct Span {
    region: Bounds,
    rows: std::ops::Range<u32>,
    data: Vec<u8>,
}
impl Span {
    fn at(&self, x: u32, y: u32) -> u8 {
        if !self.region.columns().contains(&x) || !self.rows.contains(&y) {
            return 0;
        }
        let row = if self.rows.start == y {
            0
        } else if self.rows.end == y + 1 {
            2
        } else {
            1
        };
        let width = self.region.width();
        self.data[(row * width + (x - self.region.left())) as usize]
    }
}

#[derive(Clone, Default)]
struct State {
    blend: BlendMode,
    clip: Option<Arc<RegionMask>>,
    span: Option<Arc<Span>>,
    soft: Option<Arc<SoftMask>>,
    alpha_source: u32,
}

/// A normal mark, a group composited in floating point, or a group
/// composited as an 8-bit image on a byte-backed destination.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Paint,
    /// A sampled paint server packs channels before source-over.
    SampledPaint,
    /// A single fill or stroke on an RGBA byte surface.
    Path {
        alpha: u8,
        coverage: u8,
    },
    Group,
    Image,
    /// A sampled image whose RGB and alpha have already been quantized.
    Texture,
}

enum Buffer {
    Isolated(Vec<f32>),
    Rgb(Vec<[f32; 5]>),
    Inks(Vec<[f32; 6]>),
}
struct Layer {
    region: Bounds,
    preview: Bitmap,
    data: Buffer,
    isolated: bool,
    knockout: bool,
    space: u32,
    opacity: f64,
    mode: BlendMode,
    saved: State,
    depth: usize,
    clip_depth: usize,
    bytes: usize,
}
impl Layer {
    // Store the group's contribution independently of its backdrop. The initial
    // backdrop remains available in the unchanged parent until commit. This
    // avoids subtraction of almost equal premultiplied colors for faint marks.
    fn get(&self, i: usize) -> Element {
        match &self.data {
            Buffer::Isolated(shape) => {
                let mut p = Element::pixel(self.preview.pixels.as_chunks::<4>().0[i]);
                p.shape = shape.get(i).map_or(p.alpha, |&f| f64::from(f));
                p
            }
            Buffer::Rgb(buf) => {
                let [r, g, b, a, f] = buf[i].map(f64::from);
                Element {
                    color: [r, g, b, 0.],
                    alpha: a,
                    shape: f,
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
    fn set(&mut self, i: usize, p: Element, visible: Element) {
        let [r, g, b, k] = p.color.map(|x| x as f32);
        match &mut self.data {
            Buffer::Isolated(shape) => {
                if let Some(f) = shape.get_mut(i) {
                    *f = p.shape as f32;
                }
            }
            Buffer::Rgb(buf) => buf[i] = [r, g, b, p.alpha as f32, p.shape as f32],
            Buffer::Inks(buf) => buf[i] = [r, g, b, k, p.alpha as f32, p.shape as f32],
        }
        self.preview.pixels.as_chunks_mut::<4>().0[i] = visible.rgba(self.space);
    }
}

/// Immediate drawing surface. An error is sticky until the canvas is discarded.
pub struct Canvas<'a> {
    reflow: bool,
    image_origin: [u32; 2],
    bitmap: Bitmap,
    state: State,
    stack: Vec<State>,
    unions: Vec<Option<RegionMask>>,
    layers: Vec<Layer>,
    mask_budget: usize,
    mask_bytes: usize,
    spare_bytes: usize,
    span_bytes: usize,
    spare: Vec<Vec<u8>>,
    layer_budget: usize,
    layer_bytes: usize,
    work: usize,
    work_budget: usize,
    control: Option<&'a Control<'a>>,
    poll: Option<Box<dyn Fn() -> bool + 'a>>,
    poisoned: Option<Error>,
}

impl<'a> Canvas<'a> {
    /// Create a canvas initialized to its background.
    pub fn create(config: &CanvasConfig) -> Result<Self> {
        Self::create_with_control(config, None)
    }
    pub(crate) fn create_reflow(
        config: &CanvasConfig,
        control: Option<&'a Control<'a>>,
    ) -> Result<Self> {
        let mut canvas = Self::create_with_control(config, control)?;
        canvas.reflow = true;
        Ok(canvas)
    }
    /// Create a canvas whose synchronous draws poll the supplied control.
    pub fn create_with_control(
        config: &CanvasConfig,
        control: Option<&'a Control<'a>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let format = match config.channels {
            0 | 4 => PixelFormat::Rgba8,
            1 => PixelFormat::Gray8,
            _ => return Err(Error::argument("Canvas channels must be 0, 1 or 4")),
        };
        let budget = if config.mask_budget == 0 {
            Limits::DEFAULT_LAYER_BUDGET
        } else {
            config.mask_budget
        };
        Ok(Self {
            reflow: false,
            image_origin: [0; 2],
            bitmap: Bitmap::filled(config.width, config.height, format, config.background)?,
            state: State::default(),
            stack: Vec::new(),
            unions: Vec::new(),
            layers: Vec::new(),
            mask_budget: budget,
            mask_bytes: 0,
            spare_bytes: 0,
            span_bytes: 0,
            spare: Vec::new(),
            layer_budget: Limits::DEFAULT_LAYER_BUDGET,
            layer_bytes: 0,
            work: 0,
            work_budget: Limits::DEFAULT_WORK_BUDGET,
            control,
            poll: None,
            poisoned: None,
        })
    }
    /// Place the canvas at an integer offset in the page's image sampling grid.
    /// Drawing and clipping still use coordinates local to this canvas.
    pub fn set_image_origin(&mut self, x: u32, y: u32) {
        self.image_origin = [x, y];
    }

    /// Set an owned cancellation hook for hosts that retain a canvas across calls.
    pub fn set_cancel_callback(&mut self, poll: impl Fn() -> bool + 'a) {
        self.poll = Some(Box::new(poll));
    }
    fn check(&self) -> Result<()> {
        check_cancelled(self.control)?;
        if self.poll.as_ref().is_some_and(|p| p()) {
            Err(Error::cancelled())
        } else {
            Ok(())
        }
    }
    pub(super) fn run<T>(&mut self, op: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if let Some(e) = &self.poisoned {
            return Err(e.clone());
        }
        display::settle(self.check().and_then(|()| op(self)))
            .inspect_err(|e| self.poisoned = Some(e.clone()))
    }
    /// Set the per-page raster work limit. Zero selects the default. Work
    /// already performed by this canvas is retained across limit changes.
    pub fn set_work_budget(&mut self, units: usize) -> Result<()> {
        self.run(|c| {
            c.work_budget = if units == 0 {
                Limits::DEFAULT_WORK_BUDGET
            } else {
                units
            };
            c.charge(0)
        })
    }
    /// Account for work performed by a drawing adapter, such as decoding
    /// visible source image data, in the same cumulative page budget.
    pub fn charge_work(&mut self, units: usize) -> Result<()> {
        self.run(|c| c.charge(units))
    }
    /// Maximum number of mask pixels that could still be composited. The
    /// actual clipped rows are charged by blend_alpha_mask, in paint order.
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    pub(crate) fn remaining_mask_pixels(&self) -> usize {
        self.work_budget.saturating_sub(self.work) / (4 + self.blend_cost())
    }

    fn charge(&mut self, cost: usize) -> Result<()> {
        if cost > self.work_budget.saturating_sub(self.work) || self.work > self.work_budget {
            return Err(Error::limit("Canvas raster work budget exceeded"));
        }
        self.work += cost;
        Ok(())
    }
    fn blend_cost(&self) -> usize {
        let blend = match self.state.blend {
            BlendMode::Normal => 0,
            BlendMode::Hue | BlendMode::Saturation | BlendMode::Color | BlendMode::Luminosity => 64,
            _ => 24,
        };
        let state = if self.state.soft.is_some()
            || self.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0
            || self.layers.last().is_some_and(|l| {
                !l.isolated || l.knockout || l.space == GROUP_CMYK || l.space == GROUP_GRAY
            }) {
            20 + 4 * self.layers.len()
        } else {
            0
        };
        blend + state
    }
    /// Device width in pixels.
    pub fn width(&self) -> u32 {
        self.bitmap.width
    }
    /// Device height in pixels.
    pub fn height(&self) -> u32 {
        self.bitmap.height
    }
    fn area(&self) -> usize {
        self.width() as usize * self.height() as usize
    }
    /// Pixel memory including shared clip masks, retained scratch and current layers.
    pub fn memory_size(&self) -> usize {
        self.bitmap.pixels.len()
            + self.layer_bytes
            + self.mask_bytes
            + self.spare_bytes
            + self.span_bytes
    }
    /// Borrow the current working surface. Use try_bitmap after fallible drawing.
    pub fn bitmap(&self) -> &Bitmap {
        self.layers.last().map_or(&self.bitmap, |l| &l.preview)
    }
    /// A failed canvas cannot publish pixels.
    pub fn try_bitmap(&self) -> Option<&Bitmap> {
        self.poisoned.is_none().then(|| self.bitmap())
    }
    /// Consume a healthy, complete canvas.
    pub fn take(mut self) -> Result<Bitmap> {
        self.run(|c| {
            if c.layers.is_empty() && c.unions.is_empty() {
                Ok(())
            } else {
                Err(Error::argument("Unfinished canvas scope"))
            }
        })?;
        Ok(self.bitmap)
    }
    /// Set the blend function.
    pub fn set_blend(&mut self, mode: BlendMode) -> Result<()> {
        self.run(|c| {
            c.state.blend = mode;
            Ok(())
        })
    }
    /// Set shape/opacity policy for following primitives.
    pub fn set_alpha_source(&mut self, flags: u32) -> Result<()> {
        self.run(|c| {
            if flags & !(ALPHA_CONSTANT_SHAPE | ALPHA_IMAGE_SHAPE) != 0 {
                return Err(Error::argument("Invalid alpha source flags"));
            }
            c.state.alpha_source = flags;
            Ok(())
        })
    }
    fn group_space(&self) -> u32 {
        self.layers.last().map_or(GROUP_RGB, |l| l.space)
    }
    /// Native component space requested by this consumer.
    pub fn image_space(&self) -> u32 {
        if self.group_space() == GROUP_CMYK {
            GROUP_CMYK
        } else {
            GROUP_RGB
        }
    }
    /// Set the aggregate group budget before entering any layers.
    pub fn set_layer_budget(&mut self, bytes: usize) -> Result<()> {
        self.run(|c| {
            if !c.layers.is_empty() {
                return Err(Error::argument("Cannot change active layer budget"));
            }
            c.layer_budget = if bytes == 0 {
                Limits::DEFAULT_LAYER_BUDGET
            } else {
                bytes
            };
            Ok(())
        })
    }
    fn acquire_clip_mask(&mut self, len: usize) -> Result<Vec<u8>> {
        if len > self.mask_budget.saturating_sub(self.mask_bytes) {
            return Err(Error::limit("Canvas clip masks exceed byte budget"));
        }
        if let Some(pos) = self.spare.iter().position(|b| b.len() == len) {
            let mut m = self.spare.swap_remove(pos);
            self.spare_bytes -= len;
            m.fill(0);
            self.mask_bytes += len;
            return Ok(m);
        }
        self.mask_bytes += len;
        Ok(vec![0; len])
    }
    fn recycle_clip_buf(&mut self, buf: Vec<u8>) {
        let len = buf.len();
        self.mask_bytes -= len;
        if self.spare.len() < 4 {
            self.spare_bytes += len;
            self.spare.push(buf);
        }
    }
    fn release_clip(&mut self, mask: Option<Arc<RegionMask>>) {
        if let Some(rm) = mask.and_then(Arc::into_inner) {
            self.recycle_clip_buf(rm.data);
        }
    }
    fn release_soft(&mut self, mask: Option<Arc<SoftMask>>) {
        if let Some(sm) = mask.and_then(Arc::into_inner) {
            self.mask_bytes -= sm.data.len();
        }
    }
    fn replace_state(&mut self, state: State) {
        let old = std::mem::replace(&mut self.state, state);
        self.release_span(old.span);
        self.release_clip(old.clip);
        self.release_soft(old.soft);
    }
    /// Set one byte of opacity per device pixel, or clear the current mask.
    pub fn set_soft_mask(&mut self, mask: Option<Vec<u8>>) -> Result<()> {
        self.run(|c| {
            if mask.as_ref().is_some_and(|m| m.len() != c.area()) {
                return Err(Error::argument("Invalid soft mask extent"));
            }
            let old = c.state.soft.take();
            c.release_soft(old);
            if let Some(mask) = mask {
                let region = c.region();
                let need = region.area().max(1);
                if need > c.mask_budget.saturating_sub(c.mask_bytes) {
                    return Err(Error::limit("Canvas soft mask exceeds byte budget"));
                }
                let data = if region.is_empty() {
                    vec![0; 1]
                } else if region == Bounds::full(c.width(), c.height()) {
                    mask
                } else {
                    let cw = c.width() as usize;
                    let rw = region.width() as usize;
                    let mut cropped = vec![0; need];
                    for y in region.rows() {
                        let src = y as usize * cw + region.left() as usize;
                        let dst = region.index(region.left(), y);
                        cropped[dst..dst + rw].copy_from_slice(&mask[src..src + rw]);
                    }
                    cropped
                };
                c.mask_bytes += data.len();
                c.state.soft = Some(Arc::new(SoftMask { region, data }));
            }
            Ok(())
        })
    }
    /// Save blend, alpha and mask state. Masks are shared until changed.
    pub fn save(&mut self) -> Result<()> {
        self.run(|c| {
            if c.stack.len() >= 160 {
                return Err(Error::limit("Canvas state stack limit exceeded"));
            }
            c.stack.push(c.state.clone());
            Ok(())
        })
    }
    /// Restore the most recent save in this group.
    pub fn restore(&mut self) -> Result<()> {
        self.run(|c| {
            if c.stack.len() <= c.layers.last().map_or(0, |l| l.depth) {
                return Err(Error::argument("Canvas state underflow"));
            }
            let s = c.stack.pop().unwrap();
            c.replace_state(s);
            Ok(())
        })
    }
    fn region(&self) -> Bounds {
        self.layers
            .last()
            .map_or_else(|| Bounds::full(self.width(), self.height()), |l| l.region)
    }
    fn clip_dirty(&self) -> Bounds {
        let r = self.region();
        if let Some(clip) = &self.state.clip {
            clip.dirty
        } else if let Some(span) = &self.state.span {
            r.crop(
                span.region.left(),
                span.rows.start,
                span.region.right(),
                span.rows.end,
            )
        } else {
            r
        }
    }
    fn scan_clip_region(&mut self, parent: Bounds) -> Result<Bounds> {
        let has_cancel = self.control.is_some() || self.poll.is_some();
        let (dirty, compact) = if let Some(clip) = &self.state.clip {
            (clip.dirty, false)
        } else if let Some(span) = &self.state.span {
            (
                parent.crop(
                    span.region.left(),
                    span.rows.start,
                    span.region.right(),
                    span.rows.end,
                ),
                true,
            )
        } else {
            return Ok(parent);
        };
        let (mut x0, mut y0, mut x1, mut y1) = (parent.right(), parent.bottom(), 0u32, 0u32);
        let mut y = parent.top();
        while y < parent.bottom() {
            self.check()?;
            let mut end = y + 1;
            if !has_cancel {
                if y < dirty.top() {
                    end = dirty.top().min(parent.bottom());
                } else if y >= dirty.bottom() {
                    end = parent.bottom();
                } else if compact && y > dirty.top() && end < dirty.bottom() {
                    end = dirty.bottom() - 1;
                }
            }
            self.charge((parent.width() as usize).saturating_mul((end - y) as usize))?;
            if y >= dirty.top() && y < dirty.bottom() && dirty.left() < dirty.right() {
                let mut first = dirty.left();
                let mut last = dirty.right();
                while first < last && self.clip_value(first, y) == 0 {
                    first += 1;
                }
                if first < last {
                    while self.clip_value(last - 1, y) == 0 {
                        last -= 1;
                    }
                    x0 = x0.min(first);
                    x1 = x1.max(last);
                    y0 = y0.min(y);
                    y1 = end;
                }
            }
            y = end;
        }
        if x1 > x0 && y1 > y0 {
            let area = (x1 - x0) as usize * (y1 - y0) as usize;
            if area <= parent.area() / 2 {
                Ok(Bounds::new(x0, y0, x1, y1))
            } else {
                Ok(parent)
            }
        } else {
            Ok(Bounds::default())
        }
    }
    fn root_pixel(&self, x: u32, y: u32) -> Element {
        Element::pixel(self.bitmap.pixel_rgba(x, y).unwrap_or_default())
    }
    fn backdrop(&self, depth: usize, x: u32, y: u32) -> Element {
        if depth == 0 {
            return self.root_pixel(x, y);
        }
        let l = &self.layers[depth - 1];
        let base = if l.isolated {
            Element::default()
        } else {
            self.backdrop(depth - 1, x, y).in_backdrop_space(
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
    /// Begin a cropped isolated or non-isolated transparency group.
    pub fn begin_group(&mut self, opacity: f64, mode: BlendMode, flags: u32) -> Result<()> {
        self.run(|c| {
            let allowed = GROUP_ISOLATED
                | GROUP_KNOCKOUT
                | GROUP_WHOLE_BUFFER
                | GROUP_GRAY
                | GROUP_CMYK
                | GROUP_RGB;
            let spaces = flags & (GROUP_RGB | GROUP_GRAY | GROUP_CMYK);
            let isolated = flags & GROUP_ISOLATED != 0;
            let knockout = flags & GROUP_KNOCKOUT != 0;
            if !(0.0..=1.0).contains(&opacity) || flags & !allowed != 0 || spaces.count_ones() > 1 {
                return Err(Error::argument("Invalid group opacity or flags"));
            }
            let parent_space = c.group_space();
            if !isolated && spaces == GROUP_RGB && parent_space != GROUP_RGB {
                return Err(Error::unsupported(
                    "Changing to RGB requires an isolated group",
                ));
            }
            let space = if spaces == 0 { parent_space } else { spaces };
            if !isolated
                && ((parent_space == GROUP_CMYK && space == GROUP_GRAY)
                    || (parent_space == GROUP_GRAY && space == GROUP_CMYK))
            {
                return Err(Error::unsupported(
                    "Changing between Gray and CMYK requires isolation",
                ));
            }
            if c.layers.len() >= 32 {
                return Err(Error::limit("Canvas group depth exceeds 32"));
            }
            if space == GROUP_CMYK {
                display::prepare(c.control)?;
            }
            let parent = c.region();
            let region = if flags & GROUP_WHOLE_BUFFER != 0
                || (c.state.clip.is_none() && c.state.span.is_none())
                || parent.is_empty()
            {
                parent
            } else {
                c.scan_clip_region(parent)?
            };
            let n = region.area().max(1);
            let nested = c.layers.iter().any(|l| l.knockout);
            let track = !isolated || knockout || nested;
            let bytes = n * if space == GROUP_CMYK {
                48
            } else if track {
                24
            } else {
                4
            };
            if bytes > c.layer_budget.saturating_sub(c.layer_bytes) {
                return Err(Error::limit("Group depth/byte budget exceeded"));
            }
            let data = if space == GROUP_CMYK {
                Buffer::Inks(vec![[0.; 6]; n])
            } else if !isolated || knockout {
                Buffer::Rgb(vec![[0.; 5]; n])
            } else {
                // An enclosing knockout needs the shape even of transparent marks.
                Buffer::Isolated(vec![0.; if nested { n } else { 0 }])
            };
            let mut preview = Bitmap::new(
                region.width().max(1),
                region.height().max(1),
                PixelFormat::Rgba8,
            )?;
            if !isolated {
                c.charge(region.area())?;
                for y in region.rows() {
                    c.check()?;
                    for x in region.columns() {
                        preview.pixels.as_chunks_mut::<4>().0[region.index(x, y)] =
                            c.backdrop(c.layers.len(), x, y).rgba(parent_space);
                    }
                }
            }
            c.layer_bytes += bytes;
            c.layers.push(Layer {
                region,
                preview,
                data,
                space,
                isolated,
                knockout,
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
    /// Begin an isolated RGB layer.
    pub fn begin_layer(&mut self, opacity: f64, mode: BlendMode) -> Result<()> {
        self.begin_group(opacity, mode, GROUP_ISOLATED | GROUP_RGB)
    }
    /// End a group. Discard also unwinds any unfinished inner graphics scopes.
    pub fn end_layer(&mut self, commit: bool) -> Result<()> {
        let Some(mut layer) = self.layers.pop() else {
            return self.run(|_| Err(Error::argument("No active layer")));
        };
        self.layer_bytes -= layer.bytes;
        let balanced = self.stack.len() == layer.depth && self.unions.len() == layer.clip_depth;
        while self.stack.len() > layer.depth {
            let s = self.stack.pop().unwrap();
            self.release_span(s.span);
            self.release_clip(s.clip);
            self.release_soft(s.soft);
        }
        let drained: Vec<_> = self.unions.drain(layer.clip_depth..).flatten().collect();
        for rm in drained {
            self.recycle_clip_buf(rm.data);
        }
        let saved = std::mem::take(&mut layer.saved);
        self.replace_state(saved);
        self.run(|c| {
            if !commit {
                return Ok(());
            }
            if !balanced {
                return Err(Error::argument("Unbalanced state at group commit"));
            }
            let r = layer.region;
            let dest = c.group_space();
            let cost = 2 + display::commit_work(layer.space, dest);
            let image = layer.isolated && layer.space != GROUP_CMYK && c.byte_backed();
            let source = if image { Source::Image } else { Source::Group };
            for y in r.rows() {
                c.check()?;
                for x in r.columns() {
                    let mut p = layer.get(r.index(x, y));
                    if p.shape > 0. {
                        c.charge(cost)?;
                        // The isolated knockout's float accumulator has a
                        // separate straight-byte preview for group commit.
                        if layer.isolated && layer.knockout && layer.space == GROUP_RGB {
                            let rgba = layer.preview.pixels.as_chunks::<4>().0[r.index(x, y)];
                            p.color = rgb(rgba);
                            p.alpha = unit(rgba[3]);
                        }
                        p.color = convert_source(p.color, layer.space, dest);
                        c.composite(x, y, p, layer.opacity, layer.mode, source);
                    }
                }
            }
            Ok(())
        })
    }
    fn byte_backed(&self) -> bool {
        self.layers
            .last()
            .is_none_or(|l| matches!(l.data, Buffer::Isolated(_)))
    }
    fn put(&mut self, x: u32, y: u32, p: Element, opacity: f64, mode: BlendMode) {
        self.composite(x, y, p, opacity, mode, Source::Paint);
    }
    fn composite(
        &mut self,
        x: u32,
        y: u32,
        mut p: Element,
        opacity: f64,
        mode: BlendMode,
        source: Source,
    ) {
        let r = self.region();
        if !r.contains(x, y) {
            return;
        }
        let pi = y as usize * self.width() as usize + x as usize;
        // Page rasterization converts source ink to a gray byte before
        // blending. Converting an already blended RGB pixel rounds twice.
        if self.reflow
            && self.bitmap.channels == 1
            && self.layers.is_empty()
            && mode == BlendMode::Normal
            && self.state.soft.is_none()
        {
            let [red, green, blue, _] = p.rgba(GROUP_RGB).map(u32::from);
            let gray = (77 * red + 150 * green + 29 * blue + 128) >> 8;
            let alpha = u32::from(byte(p.alpha)) * u32::from(byte(opacity)) / 255
                * u32::from(self.clip_value(x, y))
                / 255;
            let old = u32::from(self.bitmap.pixels[pi]);
            self.bitmap.pixels[pi] = ((old * (255 - alpha) + gray * alpha + 127) / 255) as u8;
            return;
        }
        let clip_byte = self.clip_value(x, y);
        let clip = unit(clip_byte);
        let factor = opacity * self.state.soft.as_ref().map_or(1., |m| unit(m.at(x, y)));
        if let Source::Path { alpha, coverage } = source {
            // Clip and soft-mask coverage round independently. The final
            // product with the packed paint alpha truncates, as in exr_pixel.
            let mut mask = (u16::from(coverage) * u16::from(clip_byte) + 127) / 255;
            if let Some(soft) = &self.state.soft {
                mask = (mask * u16::from(soft.at(x, y)) + 127) / 255;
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
            // An isolated byte image folds opacity and the soft mask into
            // alpha before the destination clip is applied.
            let alpha = f64::from(byte(p.alpha * factor));
            p.alpha = (alpha * clip).floor() / 255.;
        } else {
            if source == Source::Paint && clip < 1. && self.layers.is_empty() {
                p.alpha = (p.alpha * clip * 255.).floor() / 255.;
            } else {
                p.alpha *= clip;
            }
            p.alpha *= factor;
        }
        p.shape *= clip;
        if self.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0 {
            p.shape *= factor;
        }
        if p.shape <= 0. {
            return;
        }
        let depth = self.layers.len();
        let space = self.group_space();
        let base = if let Some(layer) = self.layers.last() {
            if layer.isolated {
                Element::default()
            } else {
                self.backdrop(depth - 1, x, y).in_backdrop_space(
                    if depth == 1 {
                        GROUP_RGB
                    } else {
                        self.layers[depth - 2].space
                    },
                    space,
                )
            }
        } else {
            self.root_pixel(x, y)
        };
        let knockout = self.layers.last().is_some_and(|l| l.knockout);
        let i = r.index(x, y);
        let old = self.layers.last().map_or(base, |l| l.get(i));
        if mode != BlendMode::Normal {
            let d = if knockout || depth == 0 {
                base
            } else {
                old.over(base, false)
            };
            let packed = self.layers.last().map_or(self.bitmap.channels == 4, |l| {
                matches!(l.data, Buffer::Isolated(_))
            });
            p.mix(d, mode, space, packed);
        }
        let out = p.over(old, knockout);
        if let Some(layer) = self.layers.last_mut() {
            layer.set(i, out, out.over(base, false));
        } else if p.alpha > 0. {
            let rgba = out.rgba(space);
            if self.bitmap.channels == 1 {
                let [red, green, blue, _] = rgba.map(u32::from);
                self.bitmap.pixels[pi] = ((77 * red + 150 * green + 29 * blue + 128) >> 8) as u8;
            } else {
                self.bitmap.pixels.as_chunks_mut::<4>().0[pi] = rgba;
            }
        }
    }

    fn clip_value(&self, x: u32, y: u32) -> u8 {
        if let Some(span) = &self.state.span {
            return span.at(x, y);
        }
        self.state.clip.as_ref().map_or(255, |m| m.at(x, y))
    }
    fn release_span(&mut self, span: Option<Arc<Span>>) {
        if let Some(span) = span.and_then(Arc::into_inner) {
            self.span_bytes -= span.data.len();
        }
    }
    fn apply_viewport(&mut self, rect: ClipRect) {
        let region = self.region();
        if region.is_empty() {
            return;
        }
        let (w, l, r) = (region.width(), region.left(), region.right());
        let mut rows = rect.rows_in(region);
        if rows == region.rows()
            && [
                (l, region.top()),
                (l, region.bottom() - 1),
                (r - 1, region.top()),
                (r - 1, region.bottom() - 1),
            ]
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
                for x in region.columns() {
                    let before = old.as_ref().map_or(255, |p| p.at(x, y));
                    data[i * w as usize + (x - l) as usize] =
                        ((u16::from(before) * u16::from(rect.at(x, y)) + 127) / 255) as u8;
                }
            }
        }
        self.release_span(old);
        self.span_bytes += data.len();
        self.state.span = Some(Arc::new(Span { region, rows, data }));
    }
    fn intersect(&mut self, mut mask: RegionMask) {
        if let Some(span) = self.state.span.take() {
            let keep = mask.dirty.crop(
                span.region.left(),
                span.rows.start,
                span.region.right(),
                span.rows.end,
            );
            for y in mask.dirty.rows() {
                let row_start = mask.region.index(mask.dirty.left(), y);
                let row = &mut mask.data[row_start..row_start + mask.dirty.width() as usize];
                if keep.rows().contains(&y) {
                    for (a, x) in row.iter_mut().zip(mask.dirty.columns()) {
                        let b = span.at(x, y);
                        *a = ((u16::from(*a) * u16::from(b) + 127) / 255) as u8;
                    }
                } else {
                    row.fill(0);
                }
            }
            mask.dirty = keep;
            self.release_span(Some(span));
        }
        if let Some(prev) = self.state.clip.take() {
            let keep = mask.dirty.crop(
                prev.dirty.left(),
                prev.dirty.top(),
                prev.dirty.right(),
                prev.dirty.bottom(),
            );
            for y in mask.dirty.rows() {
                let row_start = mask.region.index(mask.dirty.left(), y);
                let row = &mut mask.data[row_start..row_start + mask.dirty.width() as usize];
                if keep.rows().contains(&y) {
                    for (a, x) in row.iter_mut().zip(mask.dirty.columns()) {
                        let b = prev.at(x, y);
                        *a = ((u16::from(*a) * u16::from(b) + 127) / 255) as u8;
                    }
                } else {
                    row.fill(0);
                }
            }
            mask.dirty = keep;
            self.release_clip(Some(prev));
        }
        self.state.clip = Some(Arc::new(mask));
    }
    pub(super) fn begin_clip(&mut self) -> Result<()> {
        self.run(|c| {
            if c.unions.len() >= 160 {
                return Err(Error::limit("Clip nesting limit exceeded"));
            }
            c.unions.push(None);
            Ok(())
        })
    }
    pub(super) fn end_clip(&mut self) -> Result<()> {
        self.run(|c| {
            if c.unions.len() <= c.layers.last().map_or(0, |l| l.clip_depth) {
                return Err(Error::argument("Clip stack underflow"));
            }
            if let Some(m) = c.unions.pop().unwrap() {
                c.intersect(m);
            }
            Ok(())
        })
    }
    /// Intersect the current clip with a path.
    pub fn clip_path(
        &mut self,
        segments: &[PathSegment],
        matrix: [f64; 6],
        rule: FillRule,
    ) -> Result<()> {
        self.clip(segments, matrix, rule, false)
    }
    /// Intersect immediately, or append to the innermost clip union.
    pub fn clip(
        &mut self,
        segments: &[PathSegment],
        matrix: [f64; 6],
        rule: FillRule,
        accumulate: bool,
    ) -> Result<()> {
        self.run(|c| {
            let region = c.region();
            c.charge(segments.len().saturating_mul(8))?;
            if region.is_empty() {
                let _ = geometry(segments, matrix, None)?;
                if accumulate && c.unions.len() <= c.layers.last().map_or(0, |l| l.clip_depth) {
                    return Err(Error::argument("Missing clip union"));
                }
                return Ok(());
            }
            let (dirty, cov) = if let Some(rect) = ClipRect::from_path(segments, matrix) {
                if !accumulate && rect.spans_region(region) && c.state.clip.is_none() {
                    c.apply_viewport(rect);
                    return Ok(());
                }
                let dirty = rect.bounds(region);
                let mut data = vec![0; dirty.area()];
                for y in dirty.rows() {
                    for x in dirty.columns() {
                        data[dirty.index(x, y)] = rect.at(x, y);
                    }
                }
                (dirty, data)
            } else {
                let path = geometry(segments, matrix, None)?;
                let dirty = drawing_region(region, [path.as_ref(), None]).expand(1, region);
                let data =
                    if let Some(rect) = ClipRect::from_path(segments, [1., 0., 0., 1., 0., 0.]) {
                        rect.transformed_mask(dirty, matrix)
                    } else {
                        fill_coverage(dirty, segments, matrix, rule, |cost| {
                            c.check()?;
                            c.charge(cost)
                        })?
                    };
                (dirty, data)
            };
            if accumulate {
                if c.unions.len() <= c.layers.last().map_or(0, |l| l.clip_depth) {
                    return Err(Error::argument("Missing clip union"));
                }
                if c.unions.last().is_some_and(Option::is_none) {
                    let data = c.acquire_clip_mask(region.area())?;
                    *c.unions.last_mut().unwrap() = Some(RegionMask {
                        region,
                        dirty: Bounds::default(),
                        data,
                    });
                }
                c.charge(dirty.area())?;
                let target = c.unions.last_mut().unwrap().as_mut().unwrap();
                for y in dirty.rows() {
                    let src_row = (y - dirty.top()) as usize * dirty.width() as usize;
                    let dst_row = region.index(dirty.left(), y);
                    for (a, &b) in target.data[dst_row..dst_row + dirty.width() as usize]
                        .iter_mut()
                        .zip(&cov[src_row..src_row + dirty.width() as usize])
                    {
                        *a = 255
                            - (((255 - u16::from(*a)) * (255 - u16::from(b)) + 127) / 255) as u8;
                    }
                }
                target.dirty = target.dirty.union(dirty);
            } else {
                c.intersect_bytes(region, dirty, &cov)?;
            }
            Ok(())
        })
    }
    /// Intersect the clip with tightly packed, byte-sized device coverage.
    /// Bounds are half-open [left, top, right, bottom]. Unlisted pixels
    /// have zero coverage, including when the bounds are empty.
    #[doc(hidden)]
    pub fn clip_alpha_mask(&mut self, bounds: [u32; 4], bytes: &[u8]) -> Result<()> {
        self.run(|c| {
            let [l, t, r, b] = bounds;
            if r < l || b < t || r > c.width() || b > c.height() {
                return Err(Error::argument("Invalid clip mask bounds"));
            }
            let src = Bounds::new(l, t, r, b);
            if bytes.len() != src.area() {
                return Err(Error::argument("Invalid clip mask length"));
            }
            c.charge(src.area())?;
            c.intersect_bytes(c.region(), src, bytes)
        })
    }
    fn intersect_bytes(&mut self, region: Bounds, src: Bounds, bytes: &[u8]) -> Result<()> {
        if region.is_empty() || (src == region && bytes.iter().all(|&x| x == 255)) {
            return Ok(());
        }
        let dirty = region.crop(src.left(), src.top(), src.right(), src.bottom());
        let mut data = self.acquire_clip_mask(region.area())?;
        let width = dirty.width() as usize;
        for y in dirty.rows() {
            let from = src.index(dirty.left(), y);
            let to = region.index(dirty.left(), y);
            data[to..to + width].copy_from_slice(&bytes[from..from + width]);
        }
        self.intersect(RegionMask {
            region,
            dirty,
            data,
        });
        Ok(())
    }
    /// Draw a path with the supplied style.
    pub fn draw_path(
        &mut self,
        segments: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
    ) -> Result<()> {
        self.path_inner(segments, matrix, style, None)
    }
    /// Draw using explicit ink components instead of the RGB bytes in the style.
    pub fn draw_path_cmyk(
        &mut self,
        segments: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
        fill: Color,
        stroke: Color,
    ) -> Result<()> {
        self.path_inner(segments, matrix, style, Some([fill, stroke]))
    }
    // Byte-backed canvas replay uses the same per-paint rounding as PDF
    // page rendering. Knockout and ink groups retain independent shape.
    fn packed_compound(&mut self, x: u32, y: u32, colors: [[u8; 4]; 2], coverage: [u8; 2]) {
        let clip = self.clip_value(x, y);
        let opacity = self.state.soft.as_ref().map_or(255, |m| m.at(x, y));
        let mode = self.state.blend;
        let isolated = !self.layers.is_empty();
        let i = self.region().index(x, y);
        let target = self
            .layers
            .last_mut()
            .map_or(&mut self.bitmap, |l| &mut l.preview);
        let pixel = &mut target.pixels.as_chunks_mut::<4>().0[i];
        let dst = *pixel;
        *pixel = compound_rgba(dst, colors, coverage, clip, opacity, |fg| {
            if mode == BlendMode::Normal {
                return rgba_source_over(fg, dst);
            }
            let old = Element::pixel(dst);
            let visible = |p: Element| {
                if isolated {
                    p.over(Element::default(), false)
                } else {
                    p
                }
            };
            let mut src = Element::pixel(fg);
            src.mix(visible(old), mode, GROUP_RGB, true);
            visible(src.over(old, false)).rgba(GROUP_RGB)
        });
    }
    fn path_inner(
        &mut self,
        segments: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
        inks: Option<[Color; 2]>,
    ) -> Result<()> {
        self.run(|c| {
            if style.flags & !(DRAW_FILL | DRAW_STROKE) != 0
                || inks
                    .iter()
                    .flatten()
                    .flatten()
                    .any(|v| !(0.0..=1.0).contains(v))
            {
                return Err(Error::argument("Invalid path style or inks"));
            }
            if inks.is_some() {
                display::prepare(c.control)?;
            }
            let fill_path = if style.flags & DRAW_FILL != 0 {
                geometry(segments, matrix, None)?
            } else {
                None
            };
            let stroke_path = if style.flags & DRAW_STROKE != 0 {
                geometry(segments, matrix, Some(style))?
            } else {
                None
            };
            let r = drawing_region(c.region(), [fill_path.as_ref(), stroke_path.as_ref()]);
            c.charge(
                r.area()
                    .saturating_mul(4 + c.blend_cost())
                    .saturating_add(segments.len().saturating_mul(8)),
            )?;
            if style.flags == DRAW_FILL | DRAW_STROKE
                && 2 * r.area() > c.mask_budget.saturating_sub(c.mask_bytes)
            {
                return Err(Error::limit("Compound path exceeds mask budget"));
            }
            let fill = (style.flags & DRAW_FILL != 0)
                .then(|| {
                    ClipRect::from_path(segments, matrix).map_or_else(
                        || {
                            fill_coverage(r, segments, matrix, style.rule, |cost| {
                                c.check()?;
                                c.charge(cost)
                            })
                        },
                        |rect| Ok(rect.fill_mask(r)),
                    )
                })
                .transpose()?;
            let stroke = (style.flags & DRAW_STROKE != 0)
                .then(|| coverage(r, stroke_path.as_ref(), FillRule::NonZero))
                .transpose()?;
            let colors = [style.fill, style.stroke].map(u32::to_be_bytes);
            let [fc, sc] = inks.unwrap_or_else(|| colors.map(rgb)).map(|v| {
                convert(
                    v,
                    if inks.is_some() {
                        GROUP_CMYK
                    } else {
                        GROUP_RGB
                    },
                    c.group_space(),
                )
            });
            let [fa, sa] = colors.map(|v| unit(v[3]));
            let ais = c.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0;
            let compound = fill.is_some() && stroke.is_some();
            let packed_compound = compound
                && !ais
                && inks.is_none()
                && c.layers.last().map_or(c.bitmap.channels == 4, |layer| {
                    layer.space == GROUP_RGB
                        && matches!(&layer.data, Buffer::Isolated(shape) if shape.is_empty())
                });
            let keep_clear = !compound
                || (colors[0][3] == 0 && colors[1][3] == 0 && c.layers.iter().any(|l| l.knockout));
            let packed = match (&fill, &stroke) {
                (Some(mask), None) if c.byte_backed() => Some((mask, colors[0][3])),
                (None, Some(mask)) if c.byte_backed() => Some((mask, colors[1][3])),
                _ => None,
            };
            let fill = fill.as_ref().filter(|_| keep_clear || colors[0][3] != 0);
            let stroke = stroke.as_ref().filter(|_| keep_clear || colors[1][3] != 0);
            for y in r.rows() {
                c.check()?;
                for x in r.columns() {
                    let i = r.index(x, y);
                    let pair = [fill.map_or(0, |v| v[i]), stroke.map_or(0, |v| v[i])];
                    if pair == [0, 0] {
                        continue;
                    }
                    if packed_compound {
                        c.packed_compound(x, y, colors, pair);
                        continue;
                    }
                    let [f, s] = pair.map(unit);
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
                    let source = packed.map_or(Source::Paint, |(mask, alpha)| Source::Path {
                        alpha,
                        coverage: mask[i],
                    });
                    c.composite(x, y, b.over(a, true), 1., c.state.blend, source);
                }
            }
            Ok(())
        })
    }
    fn direct_page_ink(&self) -> bool {
        self.reflow
            && self.layers.is_empty()
            && self.state.blend == BlendMode::Normal
            && self.state.clip.is_none()
            && self.state.span.is_none()
            && self.state.soft.is_none()
    }

    // Fully opaque page backgrounds replace the backdrop, including
    // its alpha. Keep the same per-row cancellation points as compositing.
    fn opaque_page_rect(&mut self, bounds: Bounds, ink: [u8; 4]) -> Result<()> {
        let [red, green, blue, _] = ink.map(u32::from);
        let gray = ((77 * red + 150 * green + 29 * blue + 128) >> 8) as u8;
        let stride = self.width() as usize;
        for y in bounds.rows() {
            self.check()?;
            let start = y as usize * stride + bounds.left() as usize;
            let range = start..start + bounds.width() as usize;
            if self.bitmap.channels == 1 {
                self.bitmap.pixels[range].fill(gray);
            } else {
                self.bitmap.pixels.as_chunks_mut::<4>().0[range].fill(ink);
            }
        }
        Ok(())
    }

    /// Fill an axis-aligned device rectangle.
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32) -> Result<()> {
        self.run(|c| {
            if ![x, y, w, h].iter().all(|v| v.is_finite()) {
                return Err(Error::argument("Invalid rectangle"));
            }
            if w <= 0. || h <= 0. {
                return Ok(());
            }
            let r = c.region().crop(
                x.floor() as u32,
                y.floor() as u32,
                (x + w).ceil() as u32,
                (y + h).ceil() as u32,
            );
            c.charge(r.area().saturating_mul(4 + c.blend_cost()))?;
            if color as u8 == 255 && c.direct_page_ink() {
                return c.opaque_page_rect(r, color.to_be_bytes());
            }
            let p = Element::pixel(color.to_be_bytes()).in_space(GROUP_RGB, c.group_space());
            for yy in r.rows() {
                c.check()?;
                for xx in r.columns() {
                    c.put(xx, yy, Element { alpha: 1., ..p }, p.alpha, c.state.blend);
                }
            }
            Ok(())
        })
    }
    // Page ink alpha is multiplied with each byte of coverage using
    // truncating division before source-over, for both RGBA and gray.
    fn glyph_rows(
        &mut self,
        bounds: Bounds,
        origin: [i32; 2],
        pitch: u32,
        mask: &[u8],
        ink: [u8; 4],
    ) -> Result<()> {
        let width = bounds.width() as usize;
        let stride = self.width() as usize;
        let [dx, dy] = origin;
        let [red, green, blue, opacity] = ink.map(u32::from);
        let gray = (77 * red + 150 * green + 29 * blue + 128) >> 8;
        let black = ink == [0, 0, 0, 255];
        let ink_alpha = |coverage: u8| {
            let coverage = u32::from(coverage);
            if opacity == 255 {
                coverage
            } else {
                coverage * opacity / 255
            }
        };
        let blend = |old: u8, new: u32, alpha: u32| {
            ((u32::from(old) * (255 - alpha) + new * alpha + 127) / 255) as u8
        };
        for y in bounds.rows() {
            self.check()?;
            let start = (i64::from(y) - i64::from(dy)) as usize * pitch as usize
                + (i64::from(bounds.left()) - i64::from(dx)) as usize;
            let row = &mask[start..start + width];
            let index = y as usize * stride + bounds.left() as usize;
            if self.bitmap.channels == 1 {
                let dst = &mut self.bitmap.pixels[index..index + width];
                for (pixel, &coverage) in dst.iter_mut().zip(row) {
                    *pixel = blend(*pixel, gray, ink_alpha(coverage));
                }
            } else {
                let dst = &mut self.bitmap.pixels.as_chunks_mut::<4>().0[index..index + width];
                // Black over untouched white is the inverse of the mask.
                // Check the actual row, since earlier glyphs can overlap it.
                if black && dst.iter().all(|&pixel| pixel == [255; 4]) {
                    for (pixel, &coverage) in dst.iter_mut().zip(row) {
                        let shade = !coverage;
                        *pixel = [shade, shade, shade, 255];
                    }
                    continue;
                }
                for (pixel, &coverage) in dst.iter_mut().zip(row) {
                    let coverage = ink_alpha(coverage) as u8;
                    if coverage == 0 {
                        continue;
                    }
                    if coverage == 255 {
                        *pixel = ink;
                        continue;
                    }
                    if pixel[3] == 255 {
                        let alpha = u32::from(coverage);
                        *pixel = [
                            blend(pixel[0], red, alpha),
                            blend(pixel[1], green, alpha),
                            blend(pixel[2], blue, alpha),
                            255,
                        ];
                    } else {
                        let source = Element::pixel([ink[0], ink[1], ink[2], coverage]);
                        *pixel = source.over(Element::pixel(*pixel), false).rgba(GROUP_RGB);
                    }
                }
            }
        }
        Ok(())
    }

    /// Blend one byte of glyph coverage per source pixel.
    #[allow(clippy::too_many_arguments)]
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
        self.run(|c| {
            if u64::from(mw) * u64::from(mh) > alpha.len() as u64 {
                return Err(Error::argument("Truncated alpha mask"));
            }
            let mut r = c.region().crop(
                dx.max(0) as u32,
                dy.max(0) as u32,
                dx.saturating_add_unsigned(mw).max(0) as u32,
                dy.saturating_add_unsigned(mh).max(0) as u32,
            );
            if let Some(v) = clip_rect {
                let [l, t, right, b] = v.map(|v| v.ceil() as u32);
                r = r.crop(l, t, right, b);
            }
            c.charge(r.area().saturating_mul(4 + c.blend_cost()))?;
            if c.direct_page_ink() {
                return c.glyph_rows(r, [dx, dy], mw, alpha, color.to_be_bytes());
            }
            let p = Element::pixel(color.to_be_bytes()).in_space(GROUP_RGB, c.group_space());
            for y in r.rows() {
                c.check()?;
                let row = (i64::from(y) - i64::from(dy)) as usize * mw as usize;
                for x in r.columns() {
                    let f = unit(alpha[row + (i64::from(x) - i64::from(dx)) as usize]);
                    if f > 0. {
                        c.put(
                            x,
                            y,
                            Element {
                                alpha: f,
                                shape: f,
                                ..p
                            },
                            p.alpha,
                            c.state.blend,
                        );
                    }
                }
            }
            Ok(())
        })
    }
    /// Composite one row of same-ink fill and stroke masks as a single shape.
    /// Each byte represents coverage before applying the ink's opacity.
    #[doc(hidden)]
    pub fn blend_outline_row(
        &mut self,
        dx: i32,
        dy: i32,
        fill: &[u8],
        stroke: &[u8],
        color: u32,
    ) -> Result<()> {
        self.run(|c| {
            if fill.len() != stroke.len() {
                return Err(Error::argument("Outline mask widths differ"));
            }
            let width = u32::try_from(fill.len())
                .map_err(|_| Error::limit("Outline row exceeds width limit"))?;
            let region = c.region().crop(
                dx.max(0) as u32,
                dy.max(0) as u32,
                dx.saturating_add_unsigned(width).max(0) as u32,
                dy.saturating_add(1).max(0) as u32,
            );
            if 2 * region.area() > c.mask_budget.saturating_sub(c.mask_bytes) {
                return Err(Error::limit("Compound row exceeds mask budget"));
            }
            c.charge(region.area().saturating_mul(12 + c.blend_cost()))?;
            let ink = Element::pixel(color.to_be_bytes()).in_space(GROUP_RGB, c.group_space());
            let ais = c.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0;
            for x in region.columns() {
                let i = (i64::from(x) - i64::from(dx)) as usize;
                let (mut f, mut s) = (unit(fill[i]), unit(stroke[i]));
                if ais {
                    f *= ink.alpha;
                    s *= ink.alpha;
                }
                // Stroke wins over fill in their intersection. Keep both
                // weights in double precision through the final blend.
                let shape = f * (1. - s) + s;
                if shape > 0. {
                    let p = Element {
                        alpha: if ais { shape } else { shape * ink.alpha },
                        shape,
                        ..ink
                    };
                    c.put(x, region.top(), p, 1., c.state.blend);
                }
            }
            Ok(())
        })
    }
    /// Reflow pictures cover whole pixels in the half-open, ceiling-rounded
    /// box. Keep the original fractional origin when mapping sample centers.
    pub(crate) fn draw_reflow_image(
        &mut self,
        src: &Bitmap,
        [left, top, width, height]: [f32; 4],
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.run(|c| {
            src.validate()?;
            if ![left, top, width, height].iter().all(|v| v.is_finite()) {
                return Err(Error::argument("Invalid image rectangle"));
            }
            if width <= 0. || height <= 0. {
                return Ok(());
            }
            let region = c.clip_dirty().crop(
                left.ceil() as u32,
                top.ceil() as u32,
                (left + width).ceil() as u32,
                (top + height).ceil() as u32,
            );
            c.charge(region.area().saturating_mul(24 + c.blend_cost()))?;
            let space = c.group_space();
            for y in region.rows() {
                c.check()?;
                check_cancelled(control)?;
                let sy = (y as f32 + 0.5 - top) / height * src.height as f32 - 0.5;
                for x in region.columns() {
                    let sx = (x as f32 + 0.5 - left) / width * src.width as f32 - 0.5;
                    let p = Element::pixel(sample_rgba_bilinear(src, sx, sy))
                        .in_space(GROUP_RGB, space);
                    c.put(x, y, p, 1., c.state.blend);
                }
            }
            Ok(())
        })
    }
    /// Paint a bitmap in a device rectangle.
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
        if dst_w <= 0. || dst_h <= 0. {
            return self.run(|_| Ok(()));
        }
        self.raster_image(
            src,
            None,
            None,
            interpolate,
            [dst_w, 0., 0., dst_h, dst_x, dst_y].map(f64::from),
            opacity,
            control,
            None,
        )
    }
    /// Paint an image with a source-pixel to device transform.
    pub fn draw_image(&mut self, layer: &ImageLayer, matrix: [f64; 6], alpha: f64) -> Result<()> {
        let [a, b, c, d, e, f] = matrix;
        let w = f64::from(layer.bitmap.width);
        let h = f64::from(layer.bitmap.height);
        self.image(layer, [a * w, b * w, c * h, d * h, e, f], alpha)
    }
    /// Paint an image with the SDK unit-square to device transform.
    pub fn image(&mut self, layer: &ImageLayer, matrix: [f64; 6], alpha: f64) -> Result<()> {
        self.raster_image(
            &layer.bitmap,
            Some(layer),
            None,
            layer.interpolate,
            matrix,
            alpha,
            None,
            None,
        )
    }
    /// Paint an SDK image using native C/M/Y/K samples in a DeviceCMYK group.
    pub fn image_cmyk(
        &mut self,
        layer: &ImageLayer,
        inks: &Bitmap,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        self.raster_image(
            &layer.bitmap,
            Some(layer),
            Some(inks),
            layer.interpolate,
            matrix,
            alpha,
            None,
            None,
        )
    }
    /// Paint a native ink image with a pixel to device transform.
    pub fn draw_image_cmyk(
        &mut self,
        layer: &ImageLayer,
        inks: &Bitmap,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        let [a, b, c, d, e, f] = matrix;
        let w = f64::from(layer.bitmap.width);
        let h = f64::from(layer.bitmap.height);
        self.image_cmyk(layer, inks, [a * w, b * w, c * h, d * h, e, f], alpha)
    }
    // COLR and SVG surfaces already have device coverage. Copy one pixel
    // per sample, rotating the finished surface for sideways glyphs.
    pub(crate) fn glyph_surface(
        &mut self,
        bitmap: &Bitmap,
        [dx, dy]: [i32; 2],
        sideways: bool,
        opacity: u8,
        clip: [f32; 4],
    ) -> Result<()> {
        self.run(|canvas| {
            bitmap.validate()?;
            let (w, h) = if sideways {
                (bitmap.height, bitmap.width)
            } else {
                (bitmap.width, bitmap.height)
            };
            let [l, t, r, b] = clip.map(|v| v.ceil() as u32);
            let area = canvas.clip_dirty().crop(l, t, r, b).crop(
                dx.max(0) as u32,
                dy.max(0) as u32,
                dx.saturating_add_unsigned(w).max(0) as u32,
                dy.saturating_add_unsigned(h).max(0) as u32,
            );
            canvas.charge(area.area().saturating_mul(4 + canvas.blend_cost()))?;
            let space = canvas.group_space();
            for y in area.rows() {
                canvas.check()?;
                let v = (i64::from(y) - i64::from(dy)) as u32;
                for x in area.columns() {
                    let u = (i64::from(x) - i64::from(dx)) as u32;
                    let (sx, sy) = if sideways {
                        (v, bitmap.height - 1 - u)
                    } else {
                        (u, v)
                    };
                    let mut rgba = bitmap.pixel_rgba(sx, sy).unwrap_or_default();
                    rgba[3] = (u16::from(rgba[3]) * u16::from(opacity) / 255) as u8;
                    if rgba[3] != 0 {
                        let ink = Element::pixel(rgba).in_space(GROUP_RGB, space);
                        canvas.put(x, y, ink, 1., canvas.state.blend);
                    }
                }
            }
            Ok(())
        })
    }

    // Embedded bitmap strikes use the same 8-bit straight RGBA samples
    // as pictures. Project pixel centers at double precision, rounding
    // only the final source coordinate to single precision.
    pub(crate) fn glyph_bitmap(
        &mut self,
        bitmap: &Bitmap,
        matrix: [f64; 6],
        opacity: u8,
        clip: [f32; 4],
    ) -> Result<()> {
        self.run(|canvas| {
            bitmap.validate()?;
            let [xx, yx, xy, yy, tx, ty] = matrix;
            let sideways = yx > 0.;
            let (width, height, x0) = if sideways {
                (yx, -xy, tx + xy)
            } else {
                (xx, yy, tx)
            };
            if !matrix.iter().all(|v| v.is_finite()) || width <= 0. || height <= 0. {
                return Err(Error::argument("Invalid bitmap glyph transform"));
            }
            let [left, top, right, bottom] = clip.map(|v| v.ceil() as u32);
            let (extent_x, extent_y) = if sideways {
                (height, width)
            } else {
                (width, height)
            };
            let region = canvas.clip_dirty().crop(left, top, right, bottom).crop(
                x0.ceil() as u32,
                ty.ceil() as u32,
                (x0 + extent_x).ceil() as u32,
                (ty + extent_y).ceil() as u32,
            );
            canvas.charge(region.area().saturating_mul(24 + canvas.blend_cost()))?;
            let space = canvas.group_space();
            for y in region.rows() {
                canvas.check()?;
                let fy = (f64::from(y) + 0.5 - ty) / extent_y;
                for x in region.columns() {
                    let fx = (f64::from(x) + 0.5 - x0) / extent_x;
                    let (u, v) = if sideways { (fy, 1. - fx) } else { (fx, fy) };
                    let sx = (u * f64::from(bitmap.width) - 0.5) as f32;
                    let sy = (v * f64::from(bitmap.height) - 0.5) as f32;
                    let mut rgba = sample_rgba_bilinear(bitmap, sx, sy);
                    rgba[3] = ((u16::from(rgba[3]) * u16::from(opacity) + 127) / 255) as u8;
                    let pixel = Element::pixel(rgba).in_space(GROUP_RGB, space);
                    canvas.put(x, y, pixel, 1., canvas.state.blend);
                }
            }
            Ok(())
        })
    }
    pub(super) fn shading(&mut self, bitmap: &Bitmap, matrix: [f64; 6]) -> Result<()> {
        self.raster_image(bitmap, None, None, false, matrix, 1., None, None)
    }
    #[allow(clippy::too_many_arguments)]
    fn raster_image(
        &mut self,
        src: &Bitmap,
        layer: Option<&ImageLayer>,
        inks: Option<&Bitmap>,
        interpolate: bool,
        matrix: [f64; 6],
        alpha: f64,
        control: Option<&Control<'_>>,
        clip: Option<[f32; 4]>,
    ) -> Result<()> {
        self.run(|c| {
            src.validate()?;
            validate_layer(layer, inks)?;
            if !(0.0..=1.0).contains(&alpha) {
                return Err(Error::argument("Invalid image alpha"));
            }
            // The sink receives a tile-local placement. Restore page space
            // before inversion so a sample on an exact texel boundary is
            // evaluated in the same order as a full-page draw.
            let [ox, oy] = c.image_origin.map(f64::from);
            let mut placement = matrix;
            placement[4] += ox;
            placement[5] += oy;
            let Some(inv) = inverse(placement)? else {
                return Ok(());
            };
            // Use the SDK's order of operations at image edges. Scaling before
            // the determinant can turn a negative coordinate into a positive
            // one at a tap on the boundary. Keep the robust inverse for
            // extreme scales where direct products underflow or overflow.
            let [a, b, skew, d, tx, ty] = placement;
            let det = a * d - b * skew;
            let inv = if det.is_normal() {
                let [xx, xy, yx, yy] = [d, -b, -skew, a].map(|v| v / det);
                [xx, xy, yx, yy, -(xx * tx + yx * ty), -(xy * tx + yy * ty)]
            } else {
                inv
            };
            let space = c.group_space();
            let inks = inks.filter(|_| space == GROUP_CMYK);
            let mut r = c.clip_dirty().transformed_unit(matrix);
            if let Some(clip) = clip {
                let [l, t, right, b] = clip.map(|x| x.ceil() as u32);
                r = r.crop(l, t, right, b);
            }
            let mut cost = c.blend_cost() + if inks.is_some() { 40 } else { 0 };
            cost += if interpolate { 24 } else { 12 };
            let mut nested = layer.and_then(|l| l.mask.as_deref());
            while let Some(mask) = nested {
                cost += if mask.interpolate { 24 } else { 12 };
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
            let flags = c.state.alpha_source;
            for y in r.rows() {
                c.check()?;
                check_cancelled(control)?;
                for x in r.columns() {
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
            }
            Ok(())
        })
    }
    /// Sample a procedural source at quarter-pixel offsets through the current clip.
    pub fn paint(
        &mut self,
        source: &mut dyn PaintSource,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        self.run(|c| {
            if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
                return Err(Error::argument("Invalid paint alpha"));
            }
            if matrix
                .iter()
                .any(|v| !v.is_finite() || v.abs() > Limits::MAX_COORD)
            {
                return Err(Error::argument("Invalid paint transform"));
            }
            let scale = matrix[0]
                .abs()
                .max(matrix[1].abs())
                .max(matrix[2].abs())
                .max(matrix[3].abs());
            if scale == 0.0 {
                return Ok(());
            }
            let det = (matrix[0] / scale) * (matrix[3] / scale)
                - (matrix[1] / scale) * (matrix[2] / scale);
            let tracks_shape = c.layers.iter().any(|l| l.knockout);
            if det == 0.0
                || (alpha == 0.0
                    && (!tracks_shape || c.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0))
            {
                return Ok(());
            }
            let m0 = (matrix[3] / scale) / det / scale;
            let m1 = -(matrix[1] / scale) / det / scale;
            let m2 = -(matrix[2] / scale) / det / scale;
            let m3 = (matrix[0] / scale) / det / scale;
            let inv = [
                m0,
                m1,
                m2,
                m3,
                -(m0 * matrix[4] + m2 * matrix[5]),
                -(m1 * matrix[4] + m3 * matrix[5]),
            ];
            if !inv.iter().all(|v| v.is_finite()) {
                return Err(Error::limit("Paint source inverse exceeds precision"));
            }
            let group_space = c.group_space();
            let sample_space = c.image_space();
            let count = if sample_space == GROUP_CMYK { 4 } else { 3 };
            let cost = 48 + c.blend_cost();
            let has_clip = c.state.clip.is_some() || c.state.span.is_some();
            let r = c.clip_dirty();
            for y in r.rows() {
                c.check()?;
                let mut first = r.left();
                let mut last = r.right();
                let mut active = (last - first) as usize;
                if has_clip {
                    c.charge((last - first) as usize)?;
                    while first < last && c.clip_value(first, y) == 0 {
                        first += 1;
                    }
                    if first >= last {
                        continue;
                    }
                    while c.clip_value(last - 1, y) == 0 {
                        last -= 1;
                    }
                    active = (first..last).filter(|&x| c.clip_value(x, y) != 0).count();
                }
                let row_cost = active.saturating_mul(cost).saturating_add(if has_clip {
                    (last - first) as usize
                } else {
                    0
                });
                c.charge(row_cost)?;
                for x in first..last {
                    if has_clip && c.clip_value(x, y) == 0 {
                        continue;
                    }
                    let mut p = Element::default();
                    for (dx, dy) in SAMPLES {
                        let (u, v) = apply_matrix(inv, f64::from(x) + dx, f64::from(y) + dy);
                        if !u.is_finite() || !v.is_finite() {
                            return Err(Error::limit("Paint source sample exceeds precision"));
                        }
                        let s = source.sample(u, v, sample_space)?;
                        if ![s.shape, s.opacity]
                            .iter()
                            .chain(&s.components[..count])
                            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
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
                    if p.alpha > 0. {
                        p.color = p.color.map(|v| v / p.alpha);
                        if sample_space != GROUP_CMYK {
                            p.color = p.color.map(|v| unit(byte(v)));
                        }
                    }
                    if group_space == GROUP_GRAY {
                        p.color = gray_color(p.color);
                    }
                    c.composite(x, y, p, alpha, c.state.blend, Source::SampledPaint);
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exreader_core::error::Status;
    use std::cell::Cell;

    const ID: [f64; 6] = [1., 0., 0., 1., 0., 0.];

    fn rect(l: f64, t: f64, r: f64, b: f64) -> [PathSegment; 5] {
        [
            PathSegment::move_to(l, t),
            PathSegment::line_to(r, t),
            PathSegment::line_to(r, b),
            PathSegment::line_to(l, b),
            PathSegment::close(),
        ]
    }

    fn rgba_canvas(size: u32) -> Canvas<'static> {
        Canvas::create(&CanvasConfig::rgba(size, size, 0)).unwrap()
    }

    #[test]
    fn page_rect_matches_compositor_after_rounding_and_cropping() {
        for channels in [1, 4] {
            for paper in [0xFFFF_FFFF, 0x731A_4530, 0] {
                let mut cfg = CanvasConfig::rgba(13, 7, paper);
                cfg.channels = channels;
                let mut fast = Canvas::create_reflow(&cfg, None).unwrap();
                let mut slow = Canvas::create_reflow(&cfg, None).unwrap();
                for color in [0x1484_32FFu32, 0xFFFF_FFFF, 0x9183_7760] {
                    fast.fill_rect(-1.25, 1.8, 11., 12., color).unwrap();
                    let p = Element::pixel(color.to_be_bytes());
                    for y in 1..7 {
                        for x in 0..10 {
                            slow.put(x, y, Element { alpha: 1., ..p }, p.alpha, BlendMode::Normal);
                        }
                    }
                    assert_eq!(fast.bitmap.pixels, slow.bitmap.pixels);
                }
                assert_eq!(fast.work, 3 * 10 * 6 * 4);
            }
        }
    }

    #[test]
    fn opaque_background_obeys_work_and_row_cancellation_limits() {
        let cfg = CanvasConfig::rgba(8, 4, 0);
        let draw = |canvas: &mut Canvas<'_>| canvas.fill_rect(0., 0., 8., 4., 0xFFFF_FFFF);
        let mut limited = Canvas::create_reflow(&cfg, None).unwrap();
        limited.set_work_budget(8 * 4 * 4 - 1).unwrap();
        assert_eq!(draw(&mut limited).unwrap_err().status, Status::Limit);
        assert!(limited.bitmap.pixels.iter().all(|v| *v == 0));

        let polls = Cell::new(0);
        let mut cancelled = Canvas::create_reflow(&cfg, None).unwrap();
        cancelled.set_cancel_callback(|| {
            polls.set(polls.get() + 1);
            polls.get() == 3
        });
        assert_eq!(draw(&mut cancelled).unwrap_err().status, Status::Cancelled);
        assert!(cancelled.bitmap.pixels[..32].iter().all(|v| *v == 255));
        assert!(cancelled.bitmap.pixels[32..].iter().all(|v| *v == 0));
    }

    #[test]
    fn black_ink_respects_previously_painted_pixels() {
        let cfg = CanvasConfig::rgba(20, 2, 0xFFFF_FFFF);
        let mut page = Canvas::create_reflow(&cfg, None).unwrap();
        let mut reference = Canvas::create(&cfg).unwrap();
        let mask: Vec<u8> = (0..=255).step_by(17).collect();
        for (x, y, ink) in [
            (0, 0, 0x0000_00FF),
            (3, 1, 0x2367_E8FF),
            (4, 0, 0x0000_00FF),
            (0, 1, 0x0000_00FF),
        ] {
            for canvas in [&mut page, &mut reference] {
                canvas
                    .blend_alpha_mask(x, y, 16, 1, &mask, ink, None)
                    .unwrap();
            }
            assert_eq!(page.bitmap.pixels, reference.bitmap.pixels);
        }
    }

    #[test]
    fn page_glyph_rows_match_compositor_for_all_coverages() {
        let mask: Vec<_> = (0..=255u8).cycle().take(3 * 258).collect();
        for channels in [1, 4] {
            for paper in [0xFFFF_FFFF, 0x3191_37FF, 0x9819_E670, 0] {
                for ink in [0x0000_00FF, 0xFFFF_FFFF, 0x892E_3DFF, 0x3BA4_ED97] {
                    let mut cfg = CanvasConfig::rgba(256, 3, paper);
                    cfg.channels = channels;
                    let mut fast = Canvas::create_reflow(&cfg, None).unwrap();
                    let mut slow = Canvas::create_reflow(&cfg, None).unwrap();
                    fast.blend_alpha_mask(-1, 0, 258, 3, &mask, ink, Some([0., 0.5, 256., 3.]))
                        .unwrap();
                    for y in 1..3 {
                        for x in 0..256 {
                            let coverage = u32::from(mask[(y * 258 + x + 1) as usize]);
                            let a = unit((coverage * (ink & 255) / 255) as u8);
                            if a > 0. {
                                let source = Element {
                                    alpha: a,
                                    shape: a,
                                    ..Element::pixel(ink.to_be_bytes())
                                };
                                slow.put(x, y, source, 1., BlendMode::Normal);
                            }
                        }
                    }
                    assert_eq!(fast.bitmap.pixels, slow.bitmap.pixels);
                }
            }
        }
    }

    #[test]
    fn clip_alpha_mask_intersects_and_restores_local_coverage() {
        let mut c = rgba_canvas(3);
        c.clip_alpha_mask([0, 0, 2, 2], &[255, 128, 64, 255])
            .unwrap();
        assert_eq!(c.clip_value(2, 0), 0);
        c.save().unwrap();
        c.clip_alpha_mask([1, 0, 3, 1], &[128, 255]).unwrap();
        assert_eq!(c.clip_value(0, 0), 0);
        assert_eq!(c.clip_value(1, 0), 64);
        assert_eq!(c.clip_value(2, 0), 0);
        assert_eq!(c.clip_value(1, 1), 0);
        c.restore().unwrap();
        assert_eq!(c.clip_value(1, 0), 128);
        c.clip_alpha_mask([0; 4], &[]).unwrap();
        assert_eq!(c.clip_value(1, 0), 0);
    }

    #[test]
    fn clip_alpha_mask_checks_bounds_limits_and_cancellation() {
        for bounds in [[2, 0, 1, 1], [0, 0, 3, 1], [0, 0, 2, 2]] {
            let err = rgba_canvas(2).clip_alpha_mask(bounds, &[127]).unwrap_err();
            assert_eq!(err.status, Status::Argument);
        }
        let clip = |canvas: &mut Canvas<'_>| canvas.clip_alpha_mask([0, 0, 2, 1], &[127, 255]);
        let mut cfg = CanvasConfig::rgba(2, 2, 0);
        cfg.mask_budget = 3;
        let mut c = Canvas::create(&cfg).unwrap();
        assert_eq!(clip(&mut c).unwrap_err().status, Status::Limit);
        let mut c = rgba_canvas(2);
        c.set_work_budget(1).unwrap();
        assert_eq!(clip(&mut c).unwrap_err().status, Status::Limit);
        let mut c = rgba_canvas(2);
        c.set_cancel_callback(|| true);
        assert_eq!(clip(&mut c).unwrap_err().status, Status::Cancelled);
    }

    #[test]
    fn outline_row_combines_coverage_before_applying_opacity() {
        let mut canvas = Canvas::create(&CanvasConfig::rgba(3, 1, 0xffff_ffff)).unwrap();
        canvas
            .blend_outline_row(
                -1,
                0,
                &[0, 255, 128, 0, 0],
                &[0, 255, 128, 255, 0],
                0x0000_0080,
            )
            .unwrap();
        let red: Vec<_> = canvas.bitmap().pixels.iter().step_by(4).copied().collect();
        assert_eq!(red, [127, 159, 127]);
        let before = canvas.bitmap().pixels.clone();
        canvas
            .blend_outline_row(0, 0, &[255], &[255], 0xff00_0000)
            .unwrap();
        canvas
            .blend_outline_row(0, -1, &[255], &[255], 0xff00_00ff)
            .unwrap();
        assert_eq!(canvas.bitmap().pixels, before);
    }

    #[test]
    fn outline_row_obeys_failure_and_cancellation_contracts() {
        let mut canvas = rgba_canvas(1);
        let err = canvas
            .blend_outline_row(0, 0, &[255], &[], 255)
            .unwrap_err();
        assert_eq!(err.status, Status::Argument);
        let mut cfg = CanvasConfig::rgba(1, 1, 0);
        cfg.mask_budget = 1;
        let mut canvas = Canvas::create(&cfg).unwrap();
        let err = canvas
            .blend_outline_row(0, 0, &[255], &[255], 255)
            .unwrap_err();
        assert_eq!(err.status, Status::Limit);
        let mut canvas = rgba_canvas(1);
        canvas.set_work_budget(1).unwrap();
        let err = canvas
            .blend_outline_row(0, 0, &[255], &[255], 255)
            .unwrap_err();
        assert_eq!(err.status, Status::Limit);
        let mut canvas = rgba_canvas(1);
        canvas.set_cancel_callback(|| true);
        let err = canvas
            .blend_outline_row(0, 0, &[255], &[255], 255)
            .unwrap_err();
        assert_eq!(err.status, Status::Cancelled);
    }

    #[test]
    fn paint_rejects_exhausted_256mib_budget_before_sampling() {
        // Equivalent to test_paint_source.c:91 against Canvas's internal work counter.
        let mut c = rgba_canvas(1);
        c.work = Limits::DEFAULT_WORK_BUDGET;
        let mut calls = 0u32;
        let err = c
            .paint(
                &mut |_, _, _| {
                    calls += 1;
                    Ok(PaintSample {
                        components: [0., 0., 1., 0.],
                        shape: 1.,
                        opacity: 1.,
                    })
                },
                ID,
                1.,
            )
            .unwrap_err();
        assert_eq!(err.status, Status::Limit);
        assert_eq!(calls, 0);
        assert!(c.try_bitmap().is_none());
        assert_eq!(c.take().unwrap_err().status, Status::Limit);
    }

    #[test]
    fn paint_clipped_and_full_3072_work_budgets() {
        // Clipped 4x4 square with 2x2 EvenOdd hole on a 3072x3072 canvas:
        // scans only the 6x6 dirty box, four 4-pixel spans, and 12 covered pixels.
        let mut c = rgba_canvas(3072);
        let mut path = Vec::with_capacity(10);
        path.extend_from_slice(&rect(100., 100., 104., 104.));
        path.extend_from_slice(&rect(101., 101., 103., 103.));
        c.clip_path(&path, ID, FillRule::EvenOdd).unwrap();
        c.work = 0;
        let mut calls = 0u32;
        c.paint(
            &mut |_, _, _| {
                calls += 1;
                Ok(PaintSample {
                    components: [0., 0., 1., 0.],
                    shape: 1.,
                    opacity: 1.,
                })
            },
            ID,
            1.,
        )
        .unwrap();
        assert_eq!(calls, 12 * 4);
        assert_eq!(c.work, 6 * 6 + 16 + 12 * 48);
        assert_eq!(c.bitmap().pixel_rgba(100, 100), Some([0, 0, 255, 255]));
        assert_eq!(c.bitmap().pixel_rgba(101, 101), Some([0, 0, 0, 0]));
        assert_eq!(c.bitmap().pixel_rgba(0, 0), Some([0, 0, 0, 0]));

        // Unclipped 3072x3072 exceeds the default 256 MiB work budget mid-paint.
        let mut c = rgba_canvas(3072);
        c.work = 0;
        let mut calls = 0u32;
        let err = c
            .paint(
                &mut |_, _, _| {
                    calls += 1;
                    Ok(PaintSample {
                        components: [0., 0., 1., 0.],
                        shape: 1.,
                        opacity: 1.,
                    })
                },
                ID,
                1.,
            )
            .unwrap_err();
        assert_eq!(err.status, Status::Limit);
        assert!(calls > 0);
        assert!(c.work <= Limits::DEFAULT_WORK_BUDGET);
        assert!(c.try_bitmap().is_none());
        assert_eq!(c.take().unwrap_err().status, Status::Limit);
    }

    #[test]
    fn paint_cancellation_errors_and_validation() {
        // Cancellation triggers row-by-row on an 8x8 canvas.
        let polls = Cell::new(0u32);
        let cancel = || {
            let next = polls.get() + 1;
            polls.set(next);
            next >= 4
        };
        let control = Control::with_cancel(&cancel);
        let mut c =
            Canvas::create_with_control(&CanvasConfig::rgba(8, 8, 0), Some(&control)).unwrap();
        let mut calls = 0u32;
        let err = c
            .paint(
                &mut |_, _, _| {
                    calls += 1;
                    Ok(PaintSample {
                        components: [0., 0., 1., 0.],
                        shape: 1.,
                        opacity: 1.,
                    })
                },
                ID,
                1.,
            )
            .unwrap_err();
        assert_eq!(err.status, Status::Cancelled);
        assert!(calls <= 64);
        assert_eq!(c.take().unwrap_err().status, Status::Cancelled);

        // Sampler errors and invalid output fields poison the canvas on first sample.
        for (mode, expected) in [
            (2u32, Status::Cancelled),
            (3, Status::Io),
            (4, Status::Argument),
            (5, Status::Argument),
            (6, Status::Argument),
        ] {
            let mut c = rgba_canvas(1);
            let mut calls = 0u32;
            let err = c
                .paint(
                    &mut |_, _, _| {
                        calls += 1;
                        match mode {
                            2 => Err(Error::cancelled()),
                            3 => Err(Error::io("simulated io error")),
                            4 => Ok(PaintSample {
                                components: [f64::NAN, 0., 1., 0.],
                                shape: 1.,
                                opacity: 1.,
                            }),
                            5 => Ok(PaintSample {
                                components: [0., 0., 1., 0.],
                                shape: 2.,
                                opacity: 1.,
                            }),
                            _ => Ok(PaintSample {
                                components: [0., 0., 1., 0.],
                                shape: 1.,
                                opacity: f64::INFINITY,
                            }),
                        }
                    },
                    ID,
                    1.,
                )
                .unwrap_err();
            assert_eq!(err.status, expected);
            assert_eq!(calls, 1);
            assert!(c.try_bitmap().is_none());
            assert_eq!(c.take().unwrap_err().status, expected);
        }

        // Invalid alpha / transform reject without sampling; singular matrix is a no-op.
        for (matrix, alpha, expect_ok) in [
            (ID, f64::NAN, false),
            (ID, -1., false),
            (ID, 1.5, false),
            ([f64::INFINITY, 0., 0., 1., 0., 0.], 1., false),
            ([1e8, 0., 0., 1., 0., 0.], 1., false),
            ([1., 0., 0., 0., 0., 0.], 1., true),
        ] {
            let mut c = rgba_canvas(1);
            let mut calls = 0u32;
            let res = c.paint(
                &mut |_, _, _| {
                    calls += 1;
                    Ok(PaintSample {
                        components: [0., 0., 1., 0.],
                        shape: 1.,
                        opacity: 1.,
                    })
                },
                matrix,
                alpha,
            );
            assert_eq!(calls, 0);
            if expect_ok {
                res.unwrap();
                assert!(c.try_bitmap().is_some());
            } else {
                assert_eq!(res.unwrap_err().status, Status::Argument);
                assert!(c.try_bitmap().is_none());
            }
        }
    }

    #[test]
    fn paint_compositing_knockout_ais_gray_and_group_recovery() {
        // Knockout x CMYK/RGB x AIS x zero/half alpha x soft mask (test_paint_source.c).
        for cmyk in [false, true] {
            for ais in [false, true] {
                for zero in [false, true] {
                    for mask in [false, true] {
                        let mut c = rgba_canvas(1);
                        let space_flag = if cmyk { GROUP_CMYK } else { GROUP_RGB };
                        c.begin_group(
                            1.,
                            BlendMode::Normal,
                            GROUP_ISOLATED | GROUP_KNOCKOUT | space_flag,
                        )
                        .unwrap();
                        c.draw_path(
                            &rect(0., 0., 1., 1.),
                            ID,
                            &DrawStyle {
                                fill: 0xff00_00ff,
                                ..DrawStyle::default()
                            },
                        )
                        .unwrap();
                        c.set_alpha_source(if ais { ALPHA_CONSTANT_SHAPE } else { 0 })
                            .unwrap();
                        if mask {
                            c.set_soft_mask(Some(vec![128])).unwrap();
                        }
                        let mut seen_space = 0u32;
                        let mut calls = 0u32;
                        c.paint(
                            &mut |_, _, space| {
                                calls += 1;
                                seen_space = space;
                                Ok(PaintSample {
                                    components: [0., 0., 1., 0.],
                                    shape: 1.,
                                    opacity: 1.,
                                })
                            },
                            ID,
                            if zero { 0. } else { 0.5 },
                        )
                        .unwrap();
                        if zero && ais {
                            assert_eq!(calls, 0);
                        } else {
                            assert_eq!(seen_space, space_flag);
                        }
                        c.end_layer(true).unwrap();
                        let px = c.bitmap().pixel_rgba(0, 0).unwrap();
                        if ais {
                            assert_eq!(px[3], 255);
                        } else {
                            let want = if zero {
                                0u8
                            } else if mask {
                                64
                            } else {
                                128
                            };
                            assert!(px[3].abs_diff(want) <= 1, "{px:?} != alpha {want}");
                        }
                    }
                }
            }
        }

        // Grayscale 1-channel root canvas receives blue -> luminance byte 29.
        let mut c = Canvas::create(&CanvasConfig {
            width: 1,
            height: 1,
            channels: 1,
            background: 0,
            mask_budget: 0,
        })
        .unwrap();
        c.paint(
            &mut |_, _, _| {
                Ok(PaintSample {
                    components: [0., 0., 1., 0.],
                    shape: 1.,
                    opacity: 1.,
                })
            },
            ID,
            1.,
        )
        .unwrap();
        assert_eq!(c.bitmap().pixels[0], 29);

        // Zero-shape sample leaves transparent pixel untouched.
        let mut c = rgba_canvas(1);
        c.paint(
            &mut |_, _, _| {
                Ok(PaintSample {
                    components: [0., 0., 1., 0.],
                    shape: 0.,
                    opacity: 1.,
                })
            },
            ID,
            1.,
        )
        .unwrap();
        assert_eq!(c.bitmap().pixel_rgba(0, 0).unwrap()[3], 0);

        // Unwind after a paint failure inside a group releases layer and soft-mask storage
        // while keeping the sticky failure on take().
        let mut c = rgba_canvas(8);
        let base_mem = c.memory_size();
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED)
            .unwrap();
        c.set_soft_mask(Some(vec![128; 64])).unwrap();
        assert!(c.layer_bytes > 0 && c.mask_bytes == 64);
        c.work = Limits::DEFAULT_WORK_BUDGET;
        assert_eq!(
            c.paint(
                &mut |_, _, _| Ok(PaintSample {
                    components: [1., 0., 0., 0.],
                    shape: 1.,
                    opacity: 1.,
                }),
                ID,
                1.,
            )
            .unwrap_err()
            .status,
            Status::Limit
        );
        assert_eq!(c.end_layer(false).unwrap_err().status, Status::Limit);
        assert_eq!(c.layer_bytes, 0);
        assert_eq!(c.mask_bytes, 0);
        assert_eq!(c.memory_size(), base_mem);
        assert_eq!(c.take().unwrap_err().status, Status::Limit);

        // Healthy discard recovers full pre-group state and allows subsequent draws.
        let mut c = rgba_canvas(4);
        c.fill_rect(0., 0., 4., 4., 0x1020_30ff).unwrap();
        let before_mem = c.memory_size();
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED)
            .unwrap();
        c.set_soft_mask(Some(vec![200; 16])).unwrap();
        c.paint(
            &mut |_, _, _| {
                Ok(PaintSample {
                    components: [1., 1., 1., 0.],
                    shape: 1.,
                    opacity: 1.,
                })
            },
            ID,
            1.,
        )
        .unwrap();
        c.end_layer(false).unwrap();
        assert_eq!(c.memory_size(), before_mem);
        assert_eq!(c.bitmap().pixel_rgba(0, 0), Some([0x10, 0x20, 0x30, 0xff]));
        c.paint(
            &mut |_, _, _| {
                Ok(PaintSample {
                    components: [0., 1., 0., 0.],
                    shape: 1.,
                    opacity: 1.,
                })
            },
            ID,
            1.,
        )
        .unwrap();
        assert_eq!(c.take().unwrap().pixel_rgba(0, 0), Some([0, 255, 0, 255]));
    }
}
