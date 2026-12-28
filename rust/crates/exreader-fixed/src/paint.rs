// SPDX-License-Identifier: MIT

//! Geometry, fill textures, and drawing helpers shared by PPT and PPTX.

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Error, Result, check_cancelled};
use exreader_core::fixed::{RenderOptions, TileRect};
use exreader_core::viewport::{PageGeometry, Viewport, multiply_matrix};
use exreader_reflow::FontSet;
use exreader_reflow::graphics::{
    Canvas, CanvasConfig, DRAW_FILL, DRAW_STROKE, DrawStyle, FillRule, ImageLayer, LineCap,
    LineJoin, MASK_ALPHA, PathPoint, PathSegment, PathStroke, PathVerb,
};

use crate::text::{TextLayout, draw_text_layout};
mod glyph;

/// Synchronous PowerPoint drawing target. Paths use slide space and images
/// map the unit square through the supplied affine matrix.
pub trait PresentationSink {
    /// Whether to send vector geometry and glyph outlines.
    fn wants_paths(&self) -> bool {
        true
    }
    /// Whether to send bitmap fills.
    fn wants_images(&self) -> bool {
        true
    }
    /// True when save, clip and restore are all available.
    fn can_clip(&self) -> bool {
        true
    }
    /// Group glyphs of one style for raster targets only.
    fn batch_glyphs(&self) -> bool {
        false
    }
    /// Save the current clip.
    fn save(&mut self) -> Result<()>;
    /// Restore after a successful save, including on drawing errors.
    fn restore(&mut self) -> Result<()>;
    /// Intersect the clip with a nonzero-winding path.
    fn clip(&mut self, path: &[PathSegment], matrix: [f64; 6]) -> Result<()>;
    /// Paint a path with its local style.
    fn draw_path(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
    ) -> Result<()>;
    /// Paint glyph contours, defaulting to the ordinary vector callback.
    fn draw_glyph_path(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
    ) -> Result<()> {
        self.draw_path(path, matrix, style)
    }
    /// Paint a texture or gradient ramp.
    fn image(&mut self, layer: &ImageLayer, matrix: [f64; 6], alpha: f64) -> Result<()>;
}

impl PresentationSink for Canvas<'_> {
    fn draw_glyph_path(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
    ) -> Result<()> {
        if style.flags == DRAW_FILL && style.rule == FillRule::NonZero {
            glyph::draw(self, path, matrix, style.fill)
        } else if style.flags == DRAW_FILL | DRAW_STROKE
            && style.fill == style.stroke
            && style.rule == FillRule::NonZero
            && miter_stroke(style)
        {
            glyph::draw_bold(self, path, matrix, style)
        } else {
            self.draw_path(path, matrix, style)
        }
    }
    fn save(&mut self) -> Result<()> {
        self.save()
    }
    fn restore(&mut self) -> Result<()> {
        self.restore()
    }
    fn clip(&mut self, path: &[PathSegment], matrix: [f64; 6]) -> Result<()> {
        if rectangular_path(path) {
            self.clip_path(path, matrix, FillRule::NonZero)
        } else {
            glyph::clip(self, path, matrix)
        }
    }
    fn draw_path(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
    ) -> Result<()> {
        // The native rasterizer integrates axis-aligned rectangles by area.
        // A butt-capped horizontal or vertical rule has the same four edges.
        let axis = (matrix[1] == 0. && matrix[2] == 0.) || (matrix[0] == 0. && matrix[3] == 0.);
        if axis && let Some(rect) = rule_rectangle(path, style) {
            return self.draw_path(
                &rect,
                matrix,
                &DrawStyle {
                    fill: style.stroke,
                    ..DrawStyle::default()
                },
            );
        }
        if !(axis && rectangular_path(path))
            && style.flags == DRAW_FILL
            && style.rule == FillRule::NonZero
        {
            return glyph::draw(self, path, matrix, style.fill);
        }
        // A closed outline is the union of segment bodies and joins. Scan
        // their winding together so overlaps at corners get just one coat.
        if style.flags == DRAW_STROKE
            && miter_stroke(style)
            && path.last().is_some_and(|s| s.verb == PathVerb::Close)
            && path[1..].iter().all(|s| s.verb != PathVerb::Move)
        {
            return glyph::draw_stroke(self, path, matrix, style);
        }
        self.draw_path(path, matrix, style)
    }
    fn image(&mut self, layer: &ImageLayer, matrix: [f64; 6], alpha: f64) -> Result<()> {
        self.image(layer, matrix, alpha)
    }
}

fn miter_stroke(style: &DrawStyle) -> bool {
    style.line.join == LineJoin::Miter
        && style.line.cap == LineCap::Butt
        && style.line.width > 0.
        && style.stroke_matrix.is_none()
        && style.dashes.is_empty()
}

// Only exactly axis-aligned sides qualify for area integration.
#[allow(clippy::float_cmp)]
fn rectangular_path(path: &[PathSegment]) -> bool {
    let [a, b, c, d, end] = path else {
        return false;
    };
    if a.verb != PathVerb::Move
        || end.verb != PathVerb::Close
        || [b, c, d].iter().any(|s| s.verb != PathVerb::Line)
    {
        return false;
    }
    let [a, b, c, d] = [a, b, c, d].map(|s| s.points[0]);
    (a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y)
        || (a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x)
}

// Exact comparisons keep even slightly sloped segments on the stroke path.
#[allow(clippy::float_cmp)]
fn rule_rectangle(path: &[PathSegment], style: &DrawStyle) -> Option<[PathSegment; 5]> {
    let [start, end] = path else { return None };
    if start.verb != PathVerb::Move
        || end.verb != PathVerb::Line
        || style.flags != DRAW_STROKE
        || style.line.cap != LineCap::Butt
        || style.line.width <= 0.
        || !style.line.width.is_finite()
        || style.stroke_matrix.is_some()
        || !style.dashes.is_empty()
    {
        return None;
    }
    let (a, b) = (start.points[0], end.points[0]);
    let r = style.line.width * 0.5;
    let (dx, dy) = if a.y == b.y && a.x != b.x {
        (0., r)
    } else if a.x == b.x && a.y != b.y {
        (r, 0.)
    } else {
        return None;
    };
    Some([
        PathSegment::move_to(a.x - dx, a.y - dy),
        PathSegment::line_to(b.x + dx, a.y - dy),
        PathSegment::line_to(b.x + dx, b.y + dy),
        PathSegment::line_to(a.x - dx, b.y + dy),
        PathSegment::close(),
    ])
}

pub(crate) fn clipped(
    canvas: &mut dyn PresentationSink,
    path: &[PathSegment],
    matrix: [f64; 6],
    paint: impl FnOnce(&mut dyn PresentationSink) -> Result<()>,
) -> Result<()> {
    if !canvas.can_clip() {
        return paint(canvas);
    }
    canvas.save()?;
    let result = canvas.clip(path, matrix).and_then(|()| paint(canvas));
    result.and(canvas.restore())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Geometry {
    #[default]
    Rect,
    Ellipse,
    RoundRect,
    Triangle,
    Line,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) enum FillSpec {
    #[default]
    None,
    Solid(u32),
    PptGradient([u32; 2]),
    Gradient {
        stops: Vec<(f64, u32)>,
        angle: f64,
    },
    Image {
        image: usize,
        tile: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ShapePaint {
    pub geometry: Geometry,
    pub width: f64,
    pub height: f64,
    pub matrix: [f64; 6],
    pub text_matrix: Option<[f64; 6]>,
    pub fill: FillSpec,
    pub stroke: Option<(u32, f64)>,
    pub clip_text: bool,
    pub borders: [Option<(u32, f64)>; 4],
}

pub(crate) const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Paint one slide or tile, returning its bitmap only after a successful draw.
pub(crate) fn render_slide(
    [width, height]: [f64; 2],
    scale: f64,
    tile: Option<TileRect>,
    options: &RenderOptions,
    control: Option<&Control<'_>>,
    draw: impl FnOnce([f64; 6], &mut dyn PresentationSink) -> Result<()>,
) -> Result<Bitmap> {
    let geometry = PageGeometry {
        bounds: [0., 0., width, height],
        unit_scale: 1.,
        rotation: 0,
        y_down: true,
    };
    let mut view = Viewport::new(&geometry, scale)?;
    if let Some(rect) = tile {
        view = view.crop_tile(rect.x, rect.y, rect.width, rect.height)?;
    }
    let (width, height) = view.pixel_size()?;
    let mut canvas = Canvas::create_with_control(
        &CanvasConfig {
            width,
            height,
            channels: options.channels,
            background: options.background,
            mask_budget: options.mask_budget,
        },
        control,
    )?;
    if options.layer_budget != 0 {
        canvas.set_layer_budget(options.layer_budget)?;
    }
    if options.work_budget != 0 {
        canvas.set_work_budget(options.work_budget)?;
    }
    // The bitmap rounds its extent up. Keep the fractional page edge as an
    // independent clip, including on the last tile and under a texture clip.
    if view.width.fract() != 0. || view.height.fract() != 0. {
        let rect = geometry_path(Geometry::Rect, view.width, view.height);
        canvas.clip_path(&rect, IDENTITY, FillRule::NonZero)?;
    }
    draw(view.matrix, &mut canvas)?;
    canvas.take()
}

pub(crate) fn geometry_path(geometry: Geometry, w: f64, h: f64) -> Vec<PathSegment> {
    let k = 0.552_284_749_830_793_6;
    match geometry {
        Geometry::Ellipse => {
            let (cx, cy) = (w / 2.0, h / 2.0);
            vec![
                PathSegment::move_to(w, cy),
                PathSegment::cubic_to(w, cy + k * cy, cx + k * cx, h, cx, h),
                PathSegment::cubic_to(cx - k * cx, h, 0.0, cy + k * cy, 0.0, cy),
                PathSegment::cubic_to(0.0, cy - k * cy, cx - k * cx, 0.0, cx, 0.0),
                PathSegment::cubic_to(cx + k * cx, 0.0, w, cy - k * cy, w, cy),
                PathSegment::close(),
            ]
        }
        Geometry::RoundRect => {
            let r = w.min(h) / 6.0;
            vec![
                PathSegment::move_to(r, 0.0),
                PathSegment::line_to(w - r, 0.0),
                PathSegment::cubic_to(w - r + k * r, 0.0, w, r - k * r, w, r),
                PathSegment::line_to(w, h - r),
                PathSegment::cubic_to(w, h - r + k * r, w - r + k * r, h, w - r, h),
                PathSegment::line_to(r, h),
                PathSegment::cubic_to(r - k * r, h, 0.0, h - r + k * r, 0.0, h - r),
                PathSegment::line_to(0.0, r),
                PathSegment::cubic_to(0.0, r - k * r, r - k * r, 0.0, r, 0.0),
                PathSegment::close(),
            ]
        }
        Geometry::Triangle => vec![
            PathSegment::move_to(w / 2.0, 0.0),
            PathSegment::line_to(w, h),
            PathSegment::line_to(0.0, h),
            PathSegment::close(),
        ],
        Geometry::Line => vec![PathSegment::move_to(0.0, 0.0), PathSegment::line_to(w, h)],
        Geometry::Rect => vec![
            PathSegment::move_to(0.0, 0.0),
            PathSegment::line_to(w, 0.0),
            PathSegment::line_to(w, h),
            PathSegment::line_to(0.0, h),
            PathSegment::close(),
        ],
    }
}

pub(crate) fn texture_layer(bitmap: Bitmap) -> ImageLayer {
    ImageLayer {
        bitmap,
        mask: None,
        interpolate: true,
        mask_mode: MASK_ALPHA,
        matte: None,
    }
}

// Binary PPT maps both endpoints to texel centers. DrawingML instead
// samples the centers of 4096 equal subintervals along the gradient.
fn ppt_gradient_ramp([start, end]: [u32; 2]) -> Bitmap {
    let a = start.to_be_bytes().map(u32::from);
    let b = end.to_be_bytes().map(u32::from);
    let mut pixels = Vec::with_capacity(256 * 4);
    for x in 0..256 {
        for channel in 0..4 {
            pixels.push(((a[channel] * (255 - x) + b[channel] * x + 127) / 255) as u8);
        }
    }
    Bitmap::from_raw(256, 1, 256 * 4, 4, pixels).expect("PPT ramp bitmap")
}

fn gradient_ramp(stops: &[(f64, u32)]) -> Bitmap {
    let mut pixels = vec![0u8; 4096 * 4];
    let mut stop_index = 0usize;
    for index in 0..4096usize {
        let t = (index as f64 + 0.5) / 4096.0;
        while stop_index + 1 < stops.len() && stops[stop_index + 1].0 <= t {
            stop_index += 1;
        }
        let first_stop = stops[stop_index];
        let mut second_stop = first_stop;
        let mut factor = 0.0;
        if t > first_stop.0 && stop_index + 1 < stops.len() {
            second_stop = stops[stop_index + 1];
            let span = second_stop.0 - first_stop.0;
            factor = if span.abs() < f64::EPSILON {
                0.0
            } else {
                (t - first_stop.0) / span
            };
        }
        for channel in 0..4 {
            let shift = (3 - channel) * 8;
            let first = f64::from((first_stop.1 >> shift) & 255);
            let last = f64::from((second_stop.1 >> shift) & 255);
            pixels[index * 4 + channel] = (first + (last - first) * factor + 0.5)
                .floor()
                .clamp(0.0, 255.0) as u8;
        }
    }
    Bitmap::from_raw(4096, 1, 4096 * 4, 4, pixels).expect("ramp bitmap")
}

fn gradient_local_matrix(w: f64, h: f64, angle: f64) -> [f64; 6] {
    let x = angle.cos();
    let y = angle.sin();
    let lo = (x * w).min(0.0) + (y * h).min(0.0);
    let side = (-y * w).min(0.0) + (x * h).min(0.0);
    let span = (x * w).abs() + (y * h).abs();
    let cross = (y * w).abs() + (x * h).abs();
    [
        x * span,
        y * span,
        -y * cross,
        x * cross,
        x * lo - y * side,
        y * lo + x * side,
    ]
}

fn draw_texture(
    canvas: &mut dyn PresentationSink,
    shape: &ShapePaint,
    combined: [f64; 6],
    images: &[Bitmap],
    control: Option<&Control<'_>>,
) -> Result<()> {
    if shape.width <= 0.0 || shape.height <= 0.0 {
        return Ok(());
    }
    if !canvas.wants_images() {
        return Ok(());
    }
    if let FillSpec::PptGradient(colors) = shape.fill {
        let layer = texture_layer(ppt_gradient_ramp(colors));
        let local = [shape.width, 0.0, 0.0, shape.height, 0.0, 0.0];
        let matrix = multiply_matrix(combined, local);
        if shape.geometry == Geometry::Rect {
            return canvas.image(&layer, matrix, 1.0);
        }
        let path = geometry_path(shape.geometry, shape.width, shape.height);
        return clipped(canvas, &path, combined, |canvas| {
            canvas.image(&layer, matrix, 1.0)
        });
    }
    let path = geometry_path(shape.geometry, shape.width, shape.height);
    clipped(canvas, &path, combined, |canvas| {
        match &shape.fill {
            FillSpec::Gradient { stops, angle } => {
                let ramp = gradient_ramp(stops);
                let local = gradient_local_matrix(shape.width, shape.height, *angle);
                let matrix = multiply_matrix(combined, local);
                let mut layer = texture_layer(ramp);
                layer.interpolate = true;
                check_cancelled(control)?;
                canvas.image(&layer, matrix, 1.0)?;
            }
            FillSpec::Image { image, tile } => {
                let Some(bitmap) = images.get(*image) else {
                    return Ok(());
                };
                if bitmap.width == 0 || bitmap.height == 0 {
                    return Ok(());
                }
                let sw = f64::from(bitmap.width);
                let sh = f64::from(bitmap.height);
                if *tile {
                    let tw = sw * 0.75;
                    let th = sh * 0.75;
                    let columns = (shape.width / tw).ceil().max(1.0);
                    let rows = (shape.height / th).ceil().max(1.0);
                    if !columns.is_finite()
                        || !rows.is_finite()
                        || columns > 65536.0
                        || rows > 65536.0
                        || columns * rows > 65536.0
                    {
                        return Err(Error::limit("PPTX image tile count exceeds 65536"));
                    }
                    let mut layer = texture_layer(bitmap.clone());
                    layer.interpolate = false;
                    for row in 0..rows as usize {
                        for column in 0..columns as usize {
                            check_cancelled(control)?;
                            let local = [tw, 0.0, 0.0, th, column as f64 * tw, row as f64 * th];
                            let matrix = multiply_matrix(combined, local);
                            canvas.image(&layer, matrix, 1.0)?;
                        }
                    }
                } else {
                    let local = [shape.width, 0.0, 0.0, shape.height, 0.0, 0.0];
                    let matrix = multiply_matrix(combined, local);
                    let layer = texture_layer(bitmap.clone());
                    check_cancelled(control)?;
                    canvas.image(&layer, matrix, 1.0)?;
                }
            }
            FillSpec::None | FillSpec::Solid(_) | FillSpec::PptGradient(_) => {}
        }
        Ok(())
    })
}

pub(crate) fn draw_paint_shape(
    canvas: &mut dyn PresentationSink,
    shape: &ShapePaint,
    images: &[Bitmap],
    font_set: Option<&FontSet>,
    text: Option<&TextLayout>,
    view_matrix: [f64; 6],
    control: Option<&Control<'_>>,
) -> Result<()> {
    let combined = multiply_matrix(view_matrix, shape.matrix);
    let path = geometry_path(shape.geometry, shape.width, shape.height);
    match &shape.fill {
        FillSpec::Solid(color) if canvas.wants_paths() => {
            let style = DrawStyle {
                fill: *color,
                stroke: 0,
                flags: DRAW_FILL,
                rule: FillRule::NonZero,
                line: PathStroke::default(),
                dashes: Vec::new(),
                dash_phase: 0.0,
                stroke_matrix: None,
            };
            canvas.draw_path(&path, combined, &style)?;
        }
        FillSpec::PptGradient(_) | FillSpec::Gradient { .. } | FillSpec::Image { .. } => {
            draw_texture(canvas, shape, combined, images, control)?;
        }
        FillSpec::None | FillSpec::Solid(_) => {}
    }
    if canvas.wants_paths()
        && let Some((stroke, width)) = shape.stroke
        && width > 0.0
        && shape.geometry != Geometry::Line
    {
        let style = DrawStyle {
            fill: 0,
            stroke,
            flags: DRAW_STROKE,
            rule: FillRule::NonZero,
            line: PathStroke {
                width,
                miter_limit: 4.0,
                cap: LineCap::Butt,
                join: LineJoin::Miter,
            },
            dashes: Vec::new(),
            dash_phase: 0.0,
            stroke_matrix: None,
        };
        canvas.draw_path(&path, combined, &style)?;
    }
    if canvas.wants_paths()
        && shape.geometry == Geometry::Line
        && let Some((stroke, width)) = shape.stroke
    {
        let style = DrawStyle {
            fill: 0,
            stroke,
            flags: DRAW_STROKE,
            rule: FillRule::NonZero,
            line: PathStroke {
                width: width.max(0.01),
                miter_limit: 4.0,
                cap: LineCap::Butt,
                join: LineJoin::Miter,
            },
            dashes: Vec::new(),
            dash_phase: 0.0,
            stroke_matrix: None,
        };
        canvas.draw_path(&path, combined, &style)?;
    }
    // Borders are drawn explicitly per side by callers for table cells.
    if let Some(layout) = text
        && canvas.wants_paths()
        && !layout.glyphs.is_empty()
    {
        let text_matrix = shape.text_matrix.unwrap_or(shape.matrix);
        let draw = |canvas: &mut dyn PresentationSink| {
            draw_text_layout(canvas, layout, font_set, text_matrix, view_matrix)
        };
        if shape.clip_text {
            clipped(canvas, &path, combined, draw)?;
        } else {
            draw(canvas)?;
        }
    }
    Ok(())
}

pub(crate) fn draw_line(
    canvas: &mut dyn PresentationSink,
    a: PathPoint,
    b: PathPoint,
    color: u32,
    width: f64,
    matrix: [f64; 6],
) -> Result<()> {
    let path = [
        PathSegment::move_to(a.x, a.y),
        PathSegment::line_to(b.x, b.y),
    ];
    let style = DrawStyle {
        fill: 0,
        stroke: color,
        flags: DRAW_STROKE,
        rule: FillRule::NonZero,
        line: PathStroke {
            width: width.max(0.01),
            miter_limit: 4.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
        },
        dashes: Vec::new(),
        dash_phase: 0.0,
        stroke_matrix: None,
    };
    canvas.draw_path(&path, matrix, &style)
}

pub(crate) fn draw_cell_borders(
    canvas: &mut dyn PresentationSink,
    shape: &ShapePaint,
    view_matrix: [f64; 6],
) -> Result<()> {
    let combined = multiply_matrix(view_matrix, shape.matrix);
    if !canvas.wants_paths() {
        return Ok(());
    }
    let (w, h) = (shape.width, shape.height);
    let sides = [
        (PathPoint::new(0.0, 0.0), PathPoint::new(0.0, h)),
        (PathPoint::new(w, 0.0), PathPoint::new(w, h)),
        (PathPoint::new(0.0, 0.0), PathPoint::new(w, 0.0)),
        (PathPoint::new(0.0, h), PathPoint::new(w, h)),
    ];
    for (border, (a, b)) in shape.borders.iter().zip(sides) {
        if let Some((color, width)) = border {
            draw_line(canvas, a, b, *color, *width, combined)?;
        }
    }
    Ok(())
}
