// Affine coefficients and color channels use their conventional symbols.
#![allow(clippy::many_single_char_names)]
// SPDX-License-Identifier: MIT
//! COLR v1 paint graph traversal. Record a bounded display list to determine
//! glyph extents before allocating a surface. Gradients run in local units.
use super::*;
use crate::graphics::{BlendMode, FillRule, PaintSample, PathSegment, PathVerb};
use skrifa::color::{Brush, ColorPainter, CompositeMode, Extend, PaintError, Transform as Affine};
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
    fn parameter(&self, u: f64, v: f64) -> Option<f64> {
        match *self {
            Self::Solid => Some(0.),
            Self::Linear { x, y, dx, dy } => {
                Some(((u - x) * dx + (v - y) * dy) / (dx * dx + dy * dy))
            }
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
                // Intersect the point with the interpolated family of circles,
                // keeping the last root whose radius is nonnegative.
                let (ax, ay) = (u - x, v - y);
                let a = dx * dx + dy * dy - dr * dr;
                let b = -2. * (ax * dx + ay * dy + r * dr);
                let c = ax * ax + ay * ay - r * r;
                if a.abs() < 1e-9 {
                    return (b.abs() > 1e-9 && r - dr * c / b >= 0.).then_some(-c / b);
                }
                let disc = b * b - 4. * a * c;
                if disc < 0. {
                    return None;
                }
                let d = disc.sqrt();
                [(-b + d) / (2. * a), (-b - d) / (2. * a)]
                    .into_iter()
                    .filter(|t| r + dr * t >= 0.)
                    .max_by(f64::total_cmp)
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
            Extend::Reflect => 1. - (t.rem_euclid(2.) - 1.).abs(),
            _ => return Err(invalid()),
        };
        let i = self.stops.partition_point(|s| s.0 <= t);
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
enum Command {
    Clip(Vec<PathSegment>, Affine),
    Restore,
    Fill(Ramp, Affine),
    Layer(BlendMode),
    Commit,
}
struct Recorder<'a> {
    font: &'a FontSet,
    face: usize,
    upem: f32,
    palette: Vec<[u8; 4]>,
    foreground: [u8; 4],
    transform: Affine,
    previous: Vec<Affine>,
    commands: Vec<Command>,
    bounds: [f32; 4],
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
                if self.commands.len() >= 4096 || self.previous.len() > 32 {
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
        let opacity = f64::from(a) * f64::from(alpha) / 255.;
        let prem = |v: u8| f64::from(v) * opacity / 255.;
        Ok([prem(r), prem(g), prem(b), opacity])
    }
    fn clip(&mut self, path: Vec<PathSegment>, m: Affine) -> Result<()> {
        self.segments += path.len();
        if self.segments > 65536 {
            return Err(limit());
        }
        for s in &path {
            let n = match s.verb {
                PathVerb::Move | PathVerb::Line => 1,
                PathVerb::Quad => 2,
                PathVerb::Cubic => 3,
                PathVerb::Close => 0,
            };
            for p in &s.points[..n] {
                let (u, v) = (p.x as f32, p.y as f32);
                let x = m.xx * u + m.xy * v + m.dx;
                let y = m.yx * u + m.yy * v + m.dy;
                if !x.is_finite() || !y.is_finite() {
                    return Err(invalid());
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
                Gradient::Linear {
                    x: p0.x.into(),
                    y: p0.y.into(),
                    dx: (p1.x - p0.x).into(),
                    dy: (p1.y - p0.y).into(),
                },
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
impl ColorPainter for Recorder<'_> {
    fn push_transform(&mut self, m: Affine) {
        self.apply(|r| {
            r.previous.push(r.transform);
            r.transform *= m;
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
                .glyph_outline(r.face, glyph.to_u32())
                .map_err(|_| invalid())?;
            let factor = r.upem / 1000.;
            r.clip(
                path,
                r.transform
                    * Affine {
                        xx: factor,
                        yy: factor,
                        ..Affine::default()
                    },
            )
        });
    }
    fn push_clip_box(&mut self, b: BoundingBox<f32>) {
        self.apply(|r| {
            let [l, t, right, bottom] = [b.x_min, b.y_min, b.x_max, b.y_max].map(f64::from);
            r.clip(
                vec![
                    PathSegment::move_to(l, t),
                    PathSegment::line_to(right, t),
                    PathSegment::line_to(right, bottom),
                    PathSegment::line_to(l, bottom),
                    PathSegment::close(),
                ],
                r.transform,
            )
        });
    }
    fn pop_clip(&mut self) {
        self.apply(|r| {
            r.commands.push(Command::Restore);
            Ok(())
        });
    }
    fn fill(&mut self, brush: Brush<'_>) {
        self.apply(|r| {
            r.fills += 1;
            if r.fills > 256 {
                return Err(limit());
            }
            r.commands.push(Command::Fill(r.ramp(&brush)?, r.transform));
            Ok(())
        });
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
    let src = font.source(g.font_index)?;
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
    let upem = font.metrics(g.font_index)?.units_per_em;
    let scale = g.size / upem;
    let mut painter = Recorder {
        font,
        face: g.font_index,
        upem,
        palette,
        foreground: (color | 255).to_be_bytes(),
        transform: Affine {
            xx: scale,
            yy: -scale,
            ..Affine::default()
        },
        previous: Vec::new(),
        commands: Vec::new(),
        bounds: [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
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
    validate::graph(&face, GlyphId::new(g.glyph), &coords, control)?;
    let result = glyph.paint(skrifa::instance::LocationRef::new(&coords), &mut painter);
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
    let [l, t, r, b] = painter.bounds;
    if l > r || t > b {
        return Err(invalid());
    }
    let left = l.floor();
    let top = t.floor();
    let w = (r.ceil() - left).max(1.) as u32;
    let h = (b.ceil() - top).max(1.) as u32;
    if u64::from(w) * u64::from(h) > 4_194_304 {
        return Err(limit());
    }
    let matrix = |m: Affine| [m.xx, m.yx, m.xy, m.yy, m.dx - left, m.dy - top].map(f64::from);
    let mut canvas = Canvas::create_with_control(&CanvasConfig::rgba(w, h, 0), control)?;
    for command in painter.commands {
        match command {
            Command::Clip(path, m) => {
                canvas.save()?;
                canvas.clip_path(&path, matrix(m), FillRule::NonZero)?;
            }
            Command::Restore => canvas.restore()?,
            Command::Fill(ramp, m) => {
                canvas.paint(&mut |x, y, _| ramp.sample(x, y), matrix(m), 1.)?;
            }
            Command::Layer(mode) => canvas.begin_layer(1., mode)?,
            Command::Commit => canvas.end_layer(true)?,
        }
    }
    Ok(GlyphImage {
        bitmap: canvas.take()?,
        left,
        top,
        scale: 1.,
        flags: 0,
    })
}
