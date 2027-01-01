// Affine coefficients and color channels use their conventional symbols.
#![allow(clippy::many_single_char_names)]
// SPDX-License-Identifier: MIT
//! COLR v1 paint graph traversal. Record a bounded display list to determine
//! glyph extents before allocating a surface. Gradients run in local units.
use super::*;
use crate::graphics::{BlendMode, DrawStyle, FillRule, PaintSample, PathSegment, PathVerb};
use exreader_core::viewport::{apply_matrix, multiply_matrix};
use skrifa::color::{Brush, ColorPainter, CompositeMode, Extend, PaintError, Transform as Affine};
use skrifa::raw::tables::colr::PaintLinearGradient;
use skrifa::raw::{TableProvider, types::BoundingBox};
use skrifa::{FontRef, GlyphId, MetadataProvider};

pub(crate) mod validate;

fn invalid() -> Error {
    Error::new(Status::Font, "Malformed COLR paint graph")
}
fn limit() -> Error {
    Error::limit("COLR glyph complexity limit exceeded")
}
fn mode(m: CompositeMode) -> Result<BlendMode> {
    Ok(match m {
        CompositeMode::SrcOver => BlendMode::Normal,
        CompositeMode::Multiply => BlendMode::Multiply,
        CompositeMode::Screen => BlendMode::Screen,
        CompositeMode::Overlay => BlendMode::Overlay,
        CompositeMode::Darken => BlendMode::Darken,
        CompositeMode::Lighten => BlendMode::Lighten,
        CompositeMode::ColorDodge => BlendMode::ColorDodge,
        CompositeMode::ColorBurn => BlendMode::ColorBurn,
        CompositeMode::HardLight => BlendMode::HardLight,
        CompositeMode::SoftLight => BlendMode::SoftLight,
        CompositeMode::Difference => BlendMode::Difference,
        CompositeMode::Exclusion => BlendMode::Exclusion,
        CompositeMode::HslHue => BlendMode::Hue,
        CompositeMode::HslSaturation => BlendMode::Saturation,
        CompositeMode::HslColor => BlendMode::Color,
        CompositeMode::HslLuminosity => BlendMode::Luminosity,
        _ => return Err(Error::unsupported("Unsupported COLR composite mode")),
    })
}
enum Gradient {
    Solid,
    Linear {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        divisor: f64,
    },
    Radial {
        x: f64,
        y: f64,
        r: f64,
        dx: f64,
        dy: f64,
        dr: f64,
    },
    Sweep {
        x: f64,
        y: f64,
        start: f64,
        end: f64,
    },
}
impl Gradient {
    /// The SDK projects onto p0-p1 when p0-p2 is zero or parallel to it.
    /// Otherwise the perpendicular to p0-p2 determines the gradient axis.
    fn linear([x, y]: [f64; 2], [dx, dy]: [f64; 2], [a, b]: [f64; 2]) -> Self {
        let det = dx * b - dy * a;
        let (dx, dy, divisor) = if det.abs() <= 1e-12 * ((dx * b).abs() + (dy * a).abs() + 1.) {
            (dx, dy, dx * dx + dy * dy)
        } else {
            (b, -a, det)
        };
        Self::Linear {
            x,
            y,
            dx,
            dy,
            divisor,
        }
    }

    fn parameter(&self, u: f64, v: f64) -> Option<f64> {
        match *self {
            Self::Solid => Some(0.),
            Self::Linear {
                x,
                y,
                dx,
                dy,
                divisor,
            } => Some(if divisor.abs() <= 1e-24 {
                0.
            } else {
                ((u - x) * dx + (v - y) * dy) / divisor
            }),
            Self::Sweep { x, y, start, end } => {
                let angle = (y - v).atan2(u - x).to_degrees().rem_euclid(360.);
                Some((angle - start) / (end - start))
            }
            Self::Radial {
                x,
                y,
                r,
                dx,
                dy,
                dr,
            } => {
                // Of the circles through this point, the SDK uses the one
                // closest to the initial circle in parameter space.
                let (ax, ay) = (u - x, v - y);
                let a = dx * dx + dy * dy - dr * dr;
                let b = ax * dx + ay * dy + r * dr;
                let c = ax * ax + ay * ay - r * r;
                let valid = |t: f64| t.is_finite() && r + dr * t >= -1e-6;
                if a.abs() <= 1e-12 {
                    let t = if b.abs() <= 1e-12 { 0. } else { c / (2. * b) };
                    return valid(t).then_some(t);
                }
                let disc = b * b - a * c;
                if disc < 0. {
                    return None;
                }
                let root = disc.sqrt();
                [(b - root) / a, (b + root) / a]
                    .into_iter()
                    .filter(|&t| valid(t))
                    .min_by(|x, y| x.abs().total_cmp(&y.abs()))
            }
        }
    }
}
struct Ramp {
    kind: Gradient,
    extend: Extend,
    stops: Vec<(f64, [f64; 4])>,
}
impl Ramp {
    fn sample(&self, x: f64, y: f64) -> Result<PaintSample> {
        let Some(t) = self.kind.parameter(x, y) else {
            return Ok(PaintSample {
                components: [0.; 4],
                shape: 0.,
                opacity: 0.,
            });
        };
        if !t.is_finite() {
            return Err(invalid());
        }
        let t = match self.extend {
            Extend::Pad => t.clamp(0., 1.),
            Extend::Repeat => t.rem_euclid(1.),
            Extend::Reflect => {
                let phase = t.rem_euclid(2.);
                if phase > 1. { 2. - phase } else { phase }
            }
            _ => return Err(invalid()),
        };
        // At a repeated stop the first color ends the preceding span.
        // This also matters outside a padded ramp when the stop is at 1.
        let i = self.stops.partition_point(|s| s.0 < t);
        let (a, from) = self.stops[i.saturating_sub(1)];
        let (b, to) = self.stops[i.min(self.stops.len() - 1)];
        let mix = if b > a {
            ((t - a) / (b - a)).clamp(0., 1.)
        } else {
            0.
        };
        let mut color: [f64; 4] = std::array::from_fn(|k| from[k] + (to[k] - from[k]) * mix);
        let alpha = color[3];
        if alpha > 0. {
            for c in &mut color[..3] {
                *c = (*c / alpha).clamp(0., 1.);
            }
        }
        Ok(PaintSample {
            components: color,
            shape: 1.,
            opacity: alpha.clamp(0., 1.),
        })
    }
}
type Matrix = [f64; 6];
const IDENTITY: Matrix = [1., 0., 0., 1., 0., 0.];

enum Command {
    Clip(Vec<PathSegment>, Matrix),
    Restore,
    Fill(Ramp, Matrix),
    Layer(BlendMode),
    Commit,
}

/// A radial brush can start after its inner circle or stop before the
/// outer one. Normalizing its stops and both radii in f32 can move a
/// dithered sample across a byte boundary. Use the original circles and
/// F2Dot14 offsets together, keeping the resolved colors and transforms.
fn restore_radials(
    commands: &mut [Command],
    paints: Vec<Option<skrifa::raw::tables::colr::PaintRadialGradient<'_>>>,
) -> Result<()> {
    if paints.is_empty() {
        return Ok(());
    }
    let radial = |cmd: &Command| {
        matches!(
            cmd,
            Command::Fill(
                Ramp {
                    kind: Gradient::Radial { .. },
                    ..
                },
                _
            )
        )
    };
    // A degenerate repeating paint may have been elided by the interpreter.
    // In that case the two walks cannot be paired by position.
    if commands.iter().filter(|cmd| radial(cmd)).count() != paints.len() {
        return Ok(());
    }
    for (command, paint) in commands.iter_mut().filter(|cmd| radial(cmd)).zip(paints) {
        let (Command::Fill(ramp, _), Some(paint)) = (command, paint) else {
            continue;
        };
        let line = paint.color_line().map_err(|_| invalid())?;
        let stops = line.color_stops();
        if stops.len() != ramp.stops.len() || line.extend() != ramp.extend {
            continue;
        }
        let x = f64::from(paint.x0().to_i16());
        let y = f64::from(paint.y0().to_i16());
        let r = f64::from(paint.radius0().to_u16());
        ramp.kind = Gradient::Radial {
            x,
            y,
            r,
            dx: f64::from(paint.x1().to_i16()) - x,
            dy: f64::from(paint.y1().to_i16()) - y,
            dr: f64::from(paint.radius1().to_u16()) - r,
        };
        for ((offset, _), raw) in ramp.stops.iter_mut().zip(stops) {
            *offset = f64::from(raw.stop_offset().to_f32());
        }
    }
    Ok(())
}

struct Recorder<'a> {
    font: &'a FontSet,
    face: usize,
    em: f64,
    palette: Vec<[u8; 4]>,
    foreground: [u8; 4],
    transform: Matrix,
    round_translation: bool,
    previous: Vec<Matrix>,
    clip_stack: Vec<bool>,
    commands: Vec<Command>,
    bounds: [f64; 4],
    error: Option<Error>,
    control: Option<&'a Control<'a>>,
    segments: usize,
    fills: usize,
}
impl Recorder<'_> {
    fn apply(&mut self, op: impl FnOnce(&mut Self) -> Result<()>) {
        if self.error.is_some() {
            return;
        }
        self.error = check_cancelled(self.control)
            .and_then(|()| {
                if self.commands.len() >= 4096 || self.previous.len() >= validate::MAX_DEPTH {
                    return Err(limit());
                }
                op(self)
            })
            .err();
    }
    fn color(&self, index: u16, alpha: f32) -> Result<[f64; 4]> {
        let [r, g, b, a] = if index == u16::MAX {
            self.foreground
        } else {
            *self.palette.get(usize::from(index)).ok_or_else(invalid)?
        };
        let opacity = (f64::from(a) / 255.) * f64::from(alpha).clamp(0., 1.);
        let prem = |v: u8| (f64::from(v) / 255.) * opacity;
        Ok([prem(r), prem(g), prem(b), opacity])
    }
    fn clip(&mut self, path: Vec<PathSegment>, m: Matrix) -> Result<()> {
        self.segments += path.len();
        if self.segments > 65536 {
            return Err(limit());
        }
        let (mut l, mut b, mut r, mut t) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for s in &path {
            let n = match s.verb {
                PathVerb::Move | PathVerb::Line => 1,
                PathVerb::Quad => 2,
                PathVerb::Cubic => 3,
                PathVerb::Close => 0,
            };
            for p in &s.points[..n] {
                l = l.min(p.x);
                b = b.min(p.y);
                r = r.max(p.x);
                t = t.max(p.y);
            }
        }
        // Measure the transformed control box in 1000-em space before
        // placing the surface on the device pixel grid.
        if l <= r && b <= t {
            for (x, y) in [(l, b), (l, t), (r, b), (r, t)] {
                let (x, y) = apply_matrix(m, x, y);
                if !x.is_finite() || !y.is_finite() {
                    return Err(invalid());
                }
                if x.abs().max(y.abs()) > 1e7 {
                    return Err(limit());
                }
                self.bounds[0] = self.bounds[0].min(x);
                self.bounds[1] = self.bounds[1].min(y);
                self.bounds[2] = self.bounds[2].max(x);
                self.bounds[3] = self.bounds[3].max(y);
            }
        }
        self.commands.push(Command::Clip(path, m));
        Ok(())
    }
    fn fill_with(&mut self, resolve: impl FnOnce(&Self) -> Result<Ramp>) {
        self.apply(|r| {
            r.fills += 1;
            if r.fills > 256 {
                return Err(limit());
            }
            r.commands.push(Command::Fill(resolve(r)?, r.transform));
            Ok(())
        });
    }

    // The interpreter adds a stop for coincident padded colors and elides
    // repeating ones. The SDK samples the original stops in all three modes.
    fn linear_glyph(&mut self, glyph: GlyphId, paint: &PaintLinearGradient<'_>) {
        self.push_clip_glyph(glyph);
        self.fill_with(|r| {
            let line = paint.color_line().map_err(|_| invalid())?;
            let x = f64::from(paint.x0().to_i16());
            let y = f64::from(paint.y0().to_i16());
            let kind = Gradient::linear(
                [x, y],
                [
                    f64::from(paint.x1().to_i16()) - x,
                    f64::from(paint.y1().to_i16()) - y,
                ],
                [
                    f64::from(paint.x2().to_i16()) - x,
                    f64::from(paint.y2().to_i16()) - y,
                ],
            );
            let mut stops = Vec::with_capacity(line.color_stops().len());
            for stop in line.color_stops() {
                let color = r.color(stop.palette_index(), stop.alpha().to_f32())?;
                stops.push((f64::from(stop.stop_offset().to_f32()), color));
            }
            Ok(Ramp {
                kind,
                extend: line.extend(),
                stops,
            })
        });
        self.pop_clip();
    }

    fn ramp(&self, brush: &Brush<'_>) -> Result<Ramp> {
        let (kind, extend, stops) = match *brush {
            Brush::Solid {
                palette_index,
                alpha,
            } => {
                return Ok(Ramp {
                    kind: Gradient::Solid,
                    extend: Extend::Pad,
                    stops: vec![(0., self.color(palette_index, alpha)?)],
                });
            }
            Brush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => (
                Gradient::linear(
                    [p0.x.into(), p0.y.into()],
                    [(p1.x - p0.x).into(), (p1.y - p0.y).into()],
                    [0., 0.],
                ),
                extend,
                color_stops,
            ),
            Brush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => (
                Gradient::Radial {
                    x: c0.x.into(),
                    y: c0.y.into(),
                    r: r0.into(),
                    dx: (c1.x - c0.x).into(),
                    dy: (c1.y - c0.y).into(),
                    dr: (r1 - r0).into(),
                },
                extend,
                color_stops,
            ),
            Brush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => (
                Gradient::Sweep {
                    x: c0.x.into(),
                    y: c0.y.into(),
                    start: start_angle.into(),
                    end: end_angle.into(),
                },
                extend,
                color_stops,
            ),
        };
        if stops.len() > 256 {
            return Err(limit());
        }
        if stops.is_empty() {
            return Err(invalid());
        }
        let mut previous = -1.0f64;
        let mut parsed_stops = Vec::with_capacity(stops.len());
        for s in stops {
            let offset = f64::from(s.offset);
            if !(0.0..=1.0).contains(&offset) || offset < previous {
                return Err(invalid());
            }
            previous = offset;
            parsed_stops.push((offset, self.color(s.palette_index, s.alpha)?));
        }
        Ok(Ramp {
            kind,
            extend,
            stops: parsed_stops,
        })
    }
}
/// Skrifa supplies the composed f32 transform. Recover a COLR rotation
/// only when its F2DOT14 angle and integral centre reproduce that transform
/// exactly. Computing it in f64 avoids residuals at e.g. 90 degrees: even
/// a tiny tilt can move a whole edge across a raster sample.
#[allow(clippy::float_cmp)] // Accept only an exactly reproducible f32 transform.
fn paint_matrix(m: Affine, em: f64) -> Matrix {
    let [xx, yx, xy, yy, dx, dy] = [m.xx, m.yx, m.xy, m.yy, m.dx, m.dy].map(f64::from);
    let matrix = [xx, yx, xy, yy, dx * em, dy * em];
    if xx != yy || xy != -yx || yx == 0.0 {
        return matrix;
    }
    // atan2 returns the principal angle. At a half turn the f32 sine
    // can have the opposite sign, so try both encodings in [-2, 2).
    let principal = (yx.atan2(xx) / std::f64::consts::PI * 16384.0).round() / 16384.0;
    let Some(half_turns) = [principal, principal - 2.0_f64.copysign(principal)]
        .into_iter()
        .find(|&value| {
            let angle = (value as f32 * 180.0).to_radians();
            m.xx == angle.cos() && m.yx == angle.sin()
        })
    else {
        return matrix;
    };
    let a = 1.0 - xx;
    let det = a * a + yx * yx;
    let cx = ((a * dx - yx * dy) / det).round() as f32;
    let cy = ((yx * dx + a * dy) / det).round() as f32;
    if m.dx != m.yx * cy + (1.0 - m.xx) * cx || m.dy != -m.yx * cx + (1.0 - m.xx) * cy {
        return matrix;
    }
    let (sin, cos) = (half_turns * std::f64::consts::PI).sin_cos();
    let cx = f64::from(cx) * em;
    let cy = f64::from(cy) * em;
    [
        cos,
        sin,
        -sin,
        cos,
        cx - cos * cx + sin * cy,
        cy - sin * cx - cos * cy,
    ]
}

impl ColorPainter for Recorder<'_> {
    fn push_transform(&mut self, mut m: Affine) {
        self.apply(|r| {
            // PaintVarTranslate applies the item delta to an FWORD before
            // scaling to pixels. FreeType rounds ties toward positive infinity.
            if r.round_translation
                && m.xx.to_bits() == 1f32.to_bits()
                && m.yy.to_bits() == 1f32.to_bits()
                && m.xy == 0.
                && m.yx == 0.
            {
                m.dx = (m.dx + 0.5).floor();
                m.dy = (m.dy + 0.5).floor();
            }
            r.previous.push(r.transform);
            r.transform = multiply_matrix(r.transform, paint_matrix(m, r.em));
            Ok(())
        });
    }
    fn pop_transform(&mut self) {
        self.apply(|r| {
            r.transform = r.previous.pop().ok_or_else(invalid)?;
            Ok(())
        });
    }
    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        self.apply(|r| {
            let path = r
                .font
                .glyph_design_outline(r.face, glyph.to_u32())
                .map_err(|_| invalid())?;
            r.clip_stack.push(true);
            r.clip(path, r.transform)
        });
    }
    fn push_clip_box(&mut self, _: BoundingBox<f32>) {
        // Only the root ClipBox determines the allocation. Applying it
        // again as a subpixel clip would blend the edges a second time.
        self.apply(|r| {
            r.clip_stack.push(false);
            Ok(())
        });
    }
    fn pop_clip(&mut self) {
        self.apply(|r| {
            if r.clip_stack.pop().ok_or_else(invalid)? {
                r.commands.push(Command::Restore);
            }
            Ok(())
        });
    }
    fn fill(&mut self, brush: Brush<'_>) {
        self.fill_with(|r| r.ramp(&brush));
    }
    fn push_layer(&mut self, m: CompositeMode) {
        self.apply(|r| {
            r.commands.push(Command::Layer(mode(m)?));
            Ok(())
        });
    }
    fn pop_layer(&mut self) {
        self.apply(|r| {
            r.commands.push(Command::Commit);
            Ok(())
        });
    }
}

pub(super) fn render(
    font: &FontSet,
    g: &Glyph,
    color: u32,
    control: Option<&Control<'_>>,
) -> Result<GlyphImage> {
    let src = font.face_input(g.font_index)?;
    let face = FontRef::from_index(&src.data, src.collection_index()).map_err(|_| invalid())?;
    let glyph = face
        .color_glyphs()
        .get(GlyphId::new(g.glyph))
        .ok_or_else(invalid)?;
    let cpal = face.cpal().map_err(|_| invalid())?;
    let records = cpal
        .color_records_array()
        .ok_or_else(invalid)?
        .map_err(|_| invalid())?;
    let start = usize::from(
        cpal.color_record_indices()
            .first()
            .ok_or_else(invalid)?
            .get(),
    );
    let palette = records
        .get(start..start + usize::from(cpal.num_palette_entries()))
        .ok_or_else(invalid)?
        .iter()
        .map(|c| [c.red, c.green, c.blue, c.alpha])
        .collect();
    let em = 1000. / f64::from(font.metrics(g.font_index)?.units_per_em);
    let scale = f64::from(g.size) / 1000.;
    let mut painter = Recorder {
        font,
        face: g.font_index,
        em,
        palette,
        foreground: (color | 255).to_be_bytes(),
        transform: IDENTITY,
        round_translation: false,
        clip_stack: Vec::new(),
        previous: Vec::new(),
        commands: Vec::new(),
        bounds: [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ],
        error: None,
        control,
        segments: 0,
        fills: 0,
    };
    let coords = font
        .normalized_coords(g.font_index)
        .unwrap_or_default()
        .iter()
        .copied()
        .map(skrifa::raw::types::F2Dot14::from_bits)
        .collect::<Vec<_>>();
    let graph = validate::graph(&face, GlyphId::new(g.glyph), &coords, control)?;
    let (result, radials) = match graph {
        validate::Graph::Linear(id, paint) => {
            painter.linear_glyph(id, &paint);
            (Ok(()), Vec::new())
        }
        validate::Graph::Interpreted {
            radials,
            round_translation,
        } => {
            painter.round_translation = round_translation;
            (
                glyph.paint(skrifa::instance::LocationRef::new(&coords), &mut painter),
                radials,
            )
        }
    };
    if let Some(e) = painter.error {
        return Err(e);
    }
    result.map_err(|e| {
        if matches!(e, PaintError::DepthLimitExceeded) {
            limit()
        } else {
            invalid()
        }
    })?;
    restore_radials(&mut painter.commands, radials)?;
    let bounds = glyph
        .bounding_box(
            skrifa::instance::LocationRef::new(&coords),
            skrifa::instance::Size::unscaled(),
        )
        .map_or(painter.bounds, |b| {
            [b.x_min, b.y_min, b.x_max, b.y_max].map(|v| f64::from(v) * em)
        });
    let [l, b, r, t] = bounds;
    if l > r || b > t || !painter.clip_stack.is_empty() {
        return Err(invalid());
    }
    let left = (l * scale).floor();
    let top = -(t * scale).ceil();
    let w = ((r * scale).ceil() - left).max(1.) as u32;
    let h = (-(b * scale).floor() - top).max(1.) as u32;
    if w.max(h) > 8192 || u64::from(w) * u64::from(h) > 8_388_608 {
        return Err(limit());
    }
    let matrix = |m| multiply_matrix([scale, 0., 0., -scale, -left, -top], m);
    let mut canvas = Canvas::create_with_control(&CanvasConfig::rgba(w, h, 0), control)?;
    for command in painter.commands {
        match command {
            Command::Clip(path, m) => {
                canvas.save()?;
                canvas.clip_path(&path, matrix(m), FillRule::NonZero)?;
            }
            Command::Restore => canvas.restore()?,
            Command::Fill(ramp, _) if matches!(ramp.kind, Gradient::Solid) => {
                let sample = ramp.sample(0., 0.)?;
                if sample.opacity > 0. {
                    let mut rgba = sample.components;
                    rgba[3] = sample.opacity;
                    let fill = u32::from_be_bytes(rgba.map(|v| (v * 255.).round() as u8));
                    let (w, h) = (f64::from(w), f64::from(h));
                    let path = [
                        PathSegment::move_to(0., 0.),
                        PathSegment::line_to(w, 0.),
                        PathSegment::line_to(w, h),
                        PathSegment::line_to(0., h),
                        PathSegment::close(),
                    ];
                    canvas.draw_path(
                        &path,
                        IDENTITY,
                        &DrawStyle {
                            fill,
                            ..DrawStyle::default()
                        },
                    )?;
                }
            }
            Command::Fill(ramp, m) => {
                let brush = multiply_matrix(matrix(m), [em, 0., 0., em, 0., 0.]);
                canvas.paint(&mut |x, y, _| ramp.sample(x, y), brush, 1.)?;
            }
            Command::Layer(mode) => canvas.begin_layer(1., mode)?,
            Command::Commit => canvas.end_layer(true)?,
        }
    }
    Ok(GlyphImage {
        bitmap: canvas.take()?,
        left: left as f32,
        top: top as f32,
        scale: 1.,
        flags: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radial_stops_keep_the_encoded_positions_and_radii() {
        use skrifa::raw::{FontData, FontRead, tables::colr::PaintRadialGradient};

        // Concentric circles with radii 0 and 545. The first two stops
        // are at 1157 and 12031 in F2Dot14 units.
        let mut raw = vec![6, 0, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 33, 0, 0, 3];
        for offset in [1157_u16, 12031, 16384] {
            raw.extend(offset.to_be_bytes());
            raw.extend([0, 0, 0x40, 0]);
        }
        let paint = PaintRadialGradient::read(FontData::new(&raw)).unwrap();
        let mut commands = [Command::Fill(
            Ramp {
                kind: Gradient::Radial {
                    x: 0.,
                    y: 0.,
                    r: 38.486_633_300_781_25,
                    dx: 0.,
                    dy: 0.,
                    dr: 506.513_366_699_218_75,
                },
                extend: Extend::Pad,
                stops: vec![
                    (0., [0., 0., 0., 1.]),
                    (0.714, [1., 0., 0., 1.]),
                    (1., [0., 0., 1., 1.]),
                ],
            },
            IDENTITY,
        )];
        restore_radials(&mut commands, vec![Some(paint)]).unwrap();
        let Command::Fill(ramp, _) = &commands[0] else {
            unreachable!()
        };
        for ((offset, _), encoded) in ramp.stops.iter().zip([1157., 12031., 16384.]) {
            let expected = encoded / 16_384_f64;
            assert_eq!(offset.to_bits(), expected.to_bits());
            assert_eq!(ramp.kind.parameter(545. * expected, 0.), Some(expected));
        }
    }

    #[test]
    fn radial_prefers_the_valid_circle_nearest_the_start() {
        let moving = Gradient::Radial {
            x: 0.,
            y: 0.,
            r: 1.,
            dx: 4.,
            dy: 0.,
            dr: 0.,
        };
        // Both centres (0,0) and (2,0) are one unit away from (1,0).
        assert_eq!(moving.parameter(1., 0.), Some(0.));
        assert_eq!(moving.parameter(0., 2.), None);
        let cone = Gradient::Radial {
            x: 0.,
            y: 0.,
            r: 0.,
            dx: 2.,
            dy: 0.,
            dr: 2.,
        };
        assert_eq!(cone.parameter(2., 0.), Some(0.5));
        assert_eq!(cone.parameter(0., 0.), Some(0.));
    }

    #[test]
    fn hard_color_stops_belong_to_the_preceding_span() {
        let ramp = Ramp {
            kind: Gradient::linear([0., 0.], [1., 0.], [0., 0.]),
            extend: Extend::Pad,
            stops: vec![
                (0., [0., 0., 0., 1.]),
                (0.5, [1., 0., 0., 1.]),
                (0.5, [0., 1., 0., 1.]),
                (1., [0., 0., 1., 1.]),
                (1., [0., 0., 0., 1.]),
            ],
        };
        let rgb = |at| {
            let c = ramp.sample(at, 0.).unwrap().components;
            [c[0], c[1], c[2]].map(|v| (v * 255.).round() as u8)
        };
        assert_eq!(rgb(0.5), [255, 0, 0]);
        assert_eq!(rgb(0.500_01), [0, 255, 0]);
        assert_eq!(rgb(2.), [0, 0, 255]);
    }
}
