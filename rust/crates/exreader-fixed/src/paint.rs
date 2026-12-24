// SPDX-License-Identifier: MIT

//! Geometry, fill textures, and drawing helpers shared by PPT and PPTX.

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Error, Result};
use exreader_core::viewport::multiply_matrix;
use exreader_reflow::FontSet;
use exreader_reflow::graphics::{
    Canvas, DRAW_FILL, DRAW_STROKE, DrawStyle, FillRule, ImageLayer, LineCap, LineJoin, MASK_ALPHA,
    PathPoint, PathSegment, PathStroke,
};

use crate::text::{TextLayout, draw_text_layout};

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
    canvas: &mut Canvas,
    shape: &ShapePaint,
    combined: [f64; 6],
    images: &[Bitmap],
) -> Result<()> {
    if shape.width <= 0.0 || shape.height <= 0.0 {
        return Ok(());
    }
    let needs_clip = shape.geometry != Geometry::Rect;
    if needs_clip {
        let path = geometry_path(shape.geometry, shape.width, shape.height);
        canvas.save()?;
        canvas.clip_path(&path, combined, FillRule::NonZero)?;
    }
    let result = (|| -> Result<()> {
        match &shape.fill {
            FillSpec::Gradient { stops, angle } => {
                let ramp = gradient_ramp(stops);
                let local = gradient_local_matrix(shape.width, shape.height, *angle);
                // Convert the C unit-square matrix to bitmap-pixel coordinates (4096 x 1).
                let px_local = [
                    local[0] / 4096.0,
                    local[1] / 4096.0,
                    local[2],
                    local[3],
                    local[4],
                    local[5],
                ];
                let matrix = multiply_matrix(combined, px_local);
                let mut layer = texture_layer(ramp);
                layer.interpolate = true;
                canvas.draw_image(&layer, matrix, 1.0)?;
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
                            let local = [
                                tw / sw,
                                0.0,
                                0.0,
                                th / sh,
                                column as f64 * tw,
                                row as f64 * th,
                            ];
                            let matrix = multiply_matrix(combined, local);
                            canvas.draw_image(&layer, matrix, 1.0)?;
                        }
                    }
                } else {
                    let local = [shape.width / sw, 0.0, 0.0, shape.height / sh, 0.0, 0.0];
                    let matrix = multiply_matrix(combined, local);
                    let layer = texture_layer(bitmap.clone());
                    canvas.draw_image(&layer, matrix, 1.0)?;
                }
            }
            FillSpec::None | FillSpec::Solid(_) => {}
        }
        Ok(())
    })();
    if needs_clip {
        let restore = canvas.restore();
        if result.is_ok() {
            result?;
            restore?;
            return Ok(());
        }
    }
    result
}

pub(crate) fn draw_paint_shape(
    canvas: &mut Canvas,
    shape: &ShapePaint,
    images: &[Bitmap],
    font_set: Option<&FontSet>,
    text: Option<&TextLayout>,
    view_matrix: [f64; 6],
) -> Result<()> {
    let combined = multiply_matrix(view_matrix, shape.matrix);
    let path = geometry_path(shape.geometry, shape.width, shape.height);
    match &shape.fill {
        FillSpec::Solid(color) => {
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
        FillSpec::Gradient { .. } | FillSpec::Image { .. } => {
            draw_texture(canvas, shape, combined, images)?;
        }
        FillSpec::None => {}
    }
    if let Some((stroke, width)) = shape.stroke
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
    if shape.geometry == Geometry::Line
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
    if let Some(layout) = text {
        let text_matrix = shape.text_matrix.unwrap_or(shape.matrix);
        if shape.clip_text {
            canvas.save()?;
            canvas.clip_path(&path, combined, FillRule::NonZero)?;
            let result = draw_text_layout(canvas, layout, font_set, text_matrix, view_matrix);
            let restore = canvas.restore();
            result?;
            restore?;
        } else {
            draw_text_layout(canvas, layout, font_set, text_matrix, view_matrix)?;
        }
    }
    Ok(())
}

pub(crate) fn draw_line(
    canvas: &mut Canvas,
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
    canvas: &mut Canvas,
    shape: &ShapePaint,
    view_matrix: [f64; 6],
) -> Result<()> {
    let combined = multiply_matrix(view_matrix, shape.matrix);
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
