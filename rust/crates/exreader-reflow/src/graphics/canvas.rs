// Affine coefficients and color channels use their conventional symbols.
#![allow(clippy::many_single_char_names)]
// SPDX-License-Identifier: MIT
use super::display;
use super::raster::{
    Bounds, ClipRect, coverage, drawing_region, geometry, inverse, sample_layer, validate_layer,
};
use super::*;
use std::sync::Arc;

/// Select DeviceCMYK for group compositing.
pub const GROUP_CMYK: u32 = 0x200;
/// Select DeviceRGB for group compositing.
pub const GROUP_RGB: u32 = 0x400;
/// Apply constant alpha and the soft mask to shape.
pub const ALPHA_CONSTANT_SHAPE: u32 = 1;
/// Treat image alpha as shape.
pub const ALPHA_IMAGE_SHAPE: u32 = 2;

type Mask = Arc<Vec<u8>>;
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
fn convert(c: Color, from: u32, to: u32) -> Color {
    if from == to {
        return c;
    }
    if to == GROUP_RGB {
        let [r, g, b] = display::cmyk_to_rgb(c);
        return [r, g, b, 0.];
    }
    display::cmyk_from_rgb([c[0], c[1], c[2]])
}
/// Convert the finished color of an image or group before blending it.
fn convert_source(c: Color, from: u32, to: u32) -> Color {
    if from == GROUP_RGB && to == GROUP_CMYK {
        display::cmyk_from_rgb(display::paint_rgb([c[0], c[1], c[2]]))
    } else {
        convert(c, from, to)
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
    fn rgba(self, space: u32) -> [u8; 4] {
        let [r, g, b, _] = convert(self.color, space, GROUP_RGB).map(byte);
        [r, g, b, byte(self.alpha)]
    }
}

// A full-width rectangular viewport has at most three non-empty row
// templates. Save/restore shares them independently of the dense mask pool.
struct Span {
    rows: std::ops::Range<u32>,
    data: Vec<u8>,
}
impl Span {
    fn at(&self, x: u32, y: u32, width: u32) -> u8 {
        if !self.rows.contains(&y) {
            return 0;
        }
        let row = if self.rows.start == y {
            0
        } else if self.rows.end == y + 1 {
            2
        } else {
            1
        };
        self.data[(row * width + x) as usize]
    }
}

#[derive(Clone, Default)]
struct State {
    blend: BlendMode,
    clip: Option<Mask>,
    span: Option<Arc<Span>>,
    soft: Option<Mask>,
    alpha_source: u32,
}

/// A normal mark, a group composited in floating point, or a group
/// composited as an 8-bit image on a byte-backed destination.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Paint,
    Group,
    Image,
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
    bitmap: Bitmap,
    state: State,
    stack: Vec<State>,
    unions: Vec<Vec<u8>>,
    layers: Vec<Layer>,
    mask_budget: usize,
    masks: usize,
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
            bitmap: Bitmap::filled(config.width, config.height, format, config.background)?,
            state: State::default(),
            stack: Vec::new(),
            unions: Vec::new(),
            layers: Vec::new(),
            mask_budget: budget,
            masks: 0,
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
            || self
                .layers
                .last()
                .is_some_and(|l| !l.isolated || l.knockout || l.space == GROUP_CMYK)
        {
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
        self.bitmap.pixels.len() + self.layer_bytes + self.masks * self.area() + self.span_bytes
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
    /// Native component space requested by this consumer.
    pub fn image_space(&self) -> u32 {
        self.layers.last().map_or(GROUP_RGB, |l| l.space)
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
    fn new_mask(&mut self) -> Result<Vec<u8>> {
        if let Some(mut m) = self.spare.pop() {
            m.fill(0);
            return Ok(m);
        }
        if self.masks >= self.mask_budget / self.area() {
            return Err(Error::limit("Canvas mask budget exceeded"));
        }
        self.masks += 1;
        Ok(vec![0; self.area()])
    }
    fn release(&mut self, mask: Option<Mask>) {
        if let Some(buf) = mask.and_then(Arc::into_inner) {
            self.spare.push(buf);
        }
    }
    fn replace_state(&mut self, state: State) {
        let old = std::mem::replace(&mut self.state, state);
        self.release_span(old.span);
        self.release(old.clip);
        self.release(old.soft);
    }
    /// Set one byte of opacity per device pixel, or clear the current mask.
    pub fn set_soft_mask(&mut self, mask: Option<Vec<u8>>) -> Result<()> {
        self.run(|c| {
            if mask.as_ref().is_some_and(|m| m.len() != c.area()) {
                return Err(Error::argument("Invalid soft mask extent"));
            }
            let old = c.state.soft.take();
            c.release(old);
            if let Some(mask) = mask {
                let mut m = c.new_mask()?;
                m.copy_from_slice(&mask);
                c.state.soft = Some(Arc::new(m));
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
    fn clipped(&self) -> Bounds {
        let r = self.region();
        self.state.clip.as_ref().map_or_else(
            || {
                self.state.span.as_ref().map_or(r, |span| {
                    r.crop(0, span.rows.start, self.width(), span.rows.end)
                })
            },
            |m| r.tight(m, self.width()),
        )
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
    /// Begin a cropped isolated or non-isolated transparency group.
    pub fn begin_group(&mut self, opacity: f64, mode: BlendMode, flags: u32) -> Result<()> {
        self.run(|c| {
            let spaces = flags & (GROUP_RGB | GROUP_CMYK);
            let isolated = flags & GROUP_ISOLATED != 0;
            let knockout = flags & GROUP_KNOCKOUT != 0;
            if !(0.0..=1.0).contains(&opacity)
                || flags & !(GROUP_ISOLATED | GROUP_KNOCKOUT | GROUP_RGB | GROUP_CMYK) != 0
                || spaces == GROUP_RGB | GROUP_CMYK
            {
                return Err(Error::argument("Invalid group opacity or flags"));
            }
            if !isolated && spaces == GROUP_RGB && c.image_space() == GROUP_CMYK {
                return Err(Error::unsupported("RGB over DeviceCMYK requires isolation"));
            }
            if c.layers.len() >= 32 {
                return Err(Error::limit("Canvas group depth exceeds 32"));
            }
            let space = if spaces == 0 { c.image_space() } else { spaces };
            if space == GROUP_CMYK {
                display::prepare(c.control)?;
            }
            let region = c.clipped();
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
                            c.backdrop(c.layers.len(), x, y).rgba(c.image_space());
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
    /// Begin an isolated layer.
    pub fn begin_layer(&mut self, opacity: f64, mode: BlendMode) -> Result<()> {
        self.begin_group(opacity, mode, GROUP_ISOLATED)
    }
    /// End a group. Discard also unwinds any unfinished inner graphics scopes.
    pub fn end_layer(&mut self, commit: bool) -> Result<()> {
        let Some(layer) = self.layers.pop() else {
            return self.run(|_| Err(Error::argument("No active layer")));
        };
        self.layer_bytes -= layer.bytes;
        let balanced = self.stack.len() == layer.depth && self.unions.len() == layer.clip_depth;
        while self.stack.len() > layer.depth {
            let s = self.stack.pop().unwrap();
            self.release_span(s.span);
            self.release(s.clip);
            self.release(s.soft);
        }
        self.spare.extend(
            self.unions
                .drain(layer.clip_depth..)
                .filter(|m| !m.is_empty()),
        );
        self.replace_state(layer.saved.clone());
        self.run(|c| {
            if !commit {
                return Ok(());
            }
            if !balanced {
                return Err(Error::argument("Unbalanced state at group commit"));
            }
            let r = layer.region;
            let dest = c.image_space();
            let cost = 2 + display::commit_work(layer.space, dest);
            let byte_backed = c
                .layers
                .last()
                .is_none_or(|l| matches!(l.data, Buffer::Isolated(_)));
            let image = layer.isolated && layer.space != GROUP_CMYK && byte_backed;
            let source = if image { Source::Image } else { Source::Group };
            for y in r.rows() {
                c.check()?;
                for x in r.columns() {
                    let mut p = layer.get(r.index(x, y));
                    if p.shape > 0. {
                        c.charge(cost)?;
                        p.color = convert_source(p.color, layer.space, dest);
                        c.composite(x, y, p, layer.opacity, layer.mode, source);
                    }
                }
            }
            Ok(())
        })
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
                * u32::from(self.clip_value(x, y, pi))
                / 255;
            let old = u32::from(self.bitmap.pixels[pi]);
            self.bitmap.pixels[pi] = ((old * (255 - alpha) + gray * alpha + 127) / 255) as u8;
            return;
        }
        let clip = unit(self.clip_value(x, y, pi));
        let factor = opacity * self.state.soft.as_ref().map_or(1., |m| unit(m[pi]));
        if source == Source::Image {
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
        let space = self.image_space();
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
            // Only an opaque byte-backed canvas uses the symmetric 8-bit
            // Exclusion product. Group buffers keep the floating-point result.
            let b = if mode == BlendMode::Exclusion
                && d.alpha >= 1.0
                && p.alpha >= 1.0
                && self.layers.last().map_or(self.bitmap.channels == 4, |l| {
                    matches!(l.data, Buffer::Isolated(_))
                }) {
                std::array::from_fn(|k| {
                    let a = u32::from(byte(d.color[k]));
                    let b = u32::from(byte(p.color[k]));
                    unit((a + b - 2 * (a * b).div_ceil(256)) as u8)
                })
            } else {
                blend(d.color, p.color, mode, space)
            };
            for (v, mixed) in p.color.iter_mut().zip(b) {
                *v += d.alpha * (mixed - *v);
            }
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

    fn clip_value(&self, x: u32, y: u32, index: usize) -> u8 {
        if let Some(span) = &self.state.span {
            return span.at(x, y, self.width());
        }
        self.state.clip.as_ref().map_or(255, |m| m[index])
    }
    fn release_span(&mut self, span: Option<Arc<Span>>) {
        if let Some(span) = span.and_then(Arc::into_inner) {
            self.span_bytes -= span.data.len();
        }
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
    fn intersect(&mut self, mut mask: Vec<u8>) {
        if let Some(span) = self.state.span.take() {
            let width = self.width();
            for (i, a) in mask.iter_mut().enumerate() {
                let b = span.at(i as u32 % width, i as u32 / width, width);
                *a = ((u16::from(*a) * u16::from(b) + 127) / 255) as u8;
            }
            self.release_span(Some(span));
        }
        if let Some(prev) = self.state.clip.take() {
            for (a, b) in mask.iter_mut().zip(prev.iter()) {
                *a = ((u16::from(*a) * u16::from(*b) + 127) / 255) as u8;
            }
            self.release(Some(prev));
        }
        self.state.clip = Some(Arc::new(mask));
    }
    pub(super) fn begin_clip(&mut self) -> Result<()> {
        self.run(|c| {
            if c.unions.len() >= 160 {
                return Err(Error::limit("Clip nesting limit exceeded"));
            }
            c.unions.push(Vec::new());
            Ok(())
        })
    }
    pub(super) fn end_clip(&mut self) -> Result<()> {
        self.run(|c| {
            if c.unions.len() <= c.layers.last().map_or(0, |l| l.clip_depth) {
                return Err(Error::argument("Clip stack underflow"));
            }
            let m = c.unions.pop().unwrap();
            if !m.is_empty() {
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
            let bounds = Bounds::full(c.width(), c.height());
            c.charge(segments.len().saturating_mul(8))?;
            let cov = if let Some(rect) = ClipRect::from_path(segments, matrix) {
                if !accumulate && rect.spans(c.width()) && c.state.clip.is_none() {
                    c.apply_viewport(rect);
                    return Ok(());
                }
                let mut data = vec![0; bounds.area()];
                for y in rect.rows(c.height()) {
                    for x in bounds.columns() {
                        data[bounds.index(x, y)] = rect.at(x, y);
                    }
                }
                data
            } else {
                let path = geometry(segments, matrix, None)?;
                if let Some(rect) = ClipRect::from_path(segments, [1., 0., 0., 1., 0., 0.]) {
                    rect.transformed_mask(bounds, matrix)
                } else {
                    coverage(bounds, path.as_ref(), rule)?
                }
            };
            if accumulate {
                if c.unions.len() <= c.layers.last().map_or(0, |l| l.clip_depth) {
                    return Err(Error::argument("Missing clip union"));
                }
                if c.unions.last().is_some_and(Vec::is_empty) {
                    let m = c.new_mask()?;
                    *c.unions.last_mut().unwrap() = m;
                }
                c.charge(bounds.area())?;
                for (a, b) in c.unions.last_mut().unwrap().iter_mut().zip(cov) {
                    *a = 255 - (((255 - u16::from(*a)) * (255 - u16::from(b)) + 127) / 255) as u8;
                }
            } else if !cov.iter().all(|&x| x == 255) {
                let mut m = c.new_mask()?;
                m.copy_from_slice(&cov);
                c.intersect(m);
            }
            Ok(())
        })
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
            if style.flags == DRAW_FILL | DRAW_STROKE && 2 * r.area() > c.mask_budget {
                return Err(Error::limit("Compound path exceeds mask budget"));
            }
            let fill = (style.flags & DRAW_FILL != 0)
                .then(|| {
                    ClipRect::from_path(segments, matrix).map_or_else(
                        || coverage(r, fill_path.as_ref(), style.rule),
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
                    c.image_space(),
                )
            });
            let [fa, sa] = colors.map(|v| unit(v[3]));
            let ais = c.state.alpha_source & ALPHA_CONSTANT_SHAPE != 0;
            for y in r.rows() {
                c.check()?;
                for x in r.columns() {
                    let i = r.index(x, y);
                    let f = fill.as_ref().map_or(0., |v| unit(v[i]));
                    let s = stroke.as_ref().map_or(0., |v| unit(v[i]));
                    if f + s == 0. {
                        continue;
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
                    c.put(x, y, b.over(a, true), 1., c.state.blend);
                }
            }
            Ok(())
        })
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
            let p = Element::pixel(color.to_be_bytes()).in_space(GROUP_RGB, c.image_space());
            for yy in r.rows() {
                c.check()?;
                for xx in r.columns() {
                    c.put(xx, yy, Element { alpha: 1., ..p }, p.alpha, c.state.blend);
                }
            }
            Ok(())
        })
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
            let p = Element::pixel(color.to_be_bytes()).in_space(GROUP_RGB, c.image_space());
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
            let region = c.clipped().crop(
                left.ceil() as u32,
                top.ceil() as u32,
                (left + width).ceil() as u32,
                (top + height).ceil() as u32,
            );
            c.charge(region.area().saturating_mul(24 + c.blend_cost()))?;
            let space = c.image_space();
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
            let region = canvas.clipped().crop(left, top, right, bottom).crop(
                x0.ceil() as u32,
                ty.ceil() as u32,
                (x0 + extent_x).ceil() as u32,
                (ty + extent_y).ceil() as u32,
            );
            canvas.charge(region.area().saturating_mul(24 + canvas.blend_cost()))?;
            let space = canvas.image_space();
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
            let Some(inv) = inverse(matrix)? else {
                return Ok(());
            };
            let space = c.image_space();
            let inks = inks.filter(|_| space == GROUP_CMYK);
            let mut r = c.clipped().transformed_unit(matrix);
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
            let flags = c.state.alpha_source;
            for y in r.rows() {
                c.check()?;
                check_cancelled(control)?;
                for x in r.columns() {
                    let mut count = 0;
                    let mut u = 0.;
                    let mut v = 0.;
                    for (dx, dy) in SAMPLES {
                        let (a, b) = apply_matrix(inv, f64::from(x) + dx, f64::from(y) + dy);
                        if (0.0..1.).contains(&a) && (0.0..1.).contains(&b) {
                            count += 1;
                            u += a;
                            v += b;
                        }
                    }
                    if count == 0 {
                        continue;
                    }
                    let n = f64::from(count);
                    let (color, intrinsic, mask) =
                        sample_layer(src, layer, inks, interpolate, u / n, v / n);
                    let f = n * 0.25;
                    let shape =
                        f * if flags & ALPHA_IMAGE_SHAPE != 0 {
                            intrinsic
                        } else {
                            1.
                        } * if layer.is_some_and(|l| l.mask_mode == MASK_ALPHA)
                            || flags & ALPHA_CONSTANT_SHAPE != 0
                        {
                            mask
                        } else {
                            1.
                        };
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
                        alpha: f * intrinsic * mask,
                        shape,
                    };
                    c.put(x, y, p, alpha, c.state.blend);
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
            if !(0.0..=1.0).contains(&alpha) {
                return Err(Error::argument("Invalid paint alpha"));
            }
            let Some(inv) = inverse(matrix)? else {
                return Ok(());
            };
            let r = c.clipped();
            let space = c.image_space();
            let count = if space == GROUP_CMYK { 4 } else { 3 };
            for y in r.rows() {
                c.check()?;
                if c.state.clip.is_some() || c.state.span.is_some() {
                    c.charge(r.width() as usize)?;
                }
                for x in r.columns() {
                    let idx = y as usize * c.width() as usize + x as usize;
                    if c.clip_value(x, y, idx) == 0 {
                        continue;
                    }
                    c.charge(48 + c.blend_cost())?;
                    let mut p = Element::default();
                    for (dx, dy) in SAMPLES {
                        let (u, v) = apply_matrix(inv, f64::from(x) + dx, f64::from(y) + dy);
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
                    if p.alpha > 0. {
                        p.color = p.color.map(|v| v / p.alpha);
                    }
                    c.put(x, y, p, alpha, c.state.blend);
                }
            }
            Ok(())
        })
    }
}
