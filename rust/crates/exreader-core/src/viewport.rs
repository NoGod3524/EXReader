// SPDX-License-Identifier: MIT

//! Format-independent page geometry and viewport transforms matching `src/viewport.c`.

use crate::error::{Error, Limits, Result};

/// Fixed-page geometry in native page coordinates (`exr_page_geometry`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageGeometry {
    /// `[x0, y0, x1, y1]` page bounds (CropBox intersected with MediaBox for PDF).
    pub bounds: [f64; 4],
    /// Positive scale factor converting page units to points (PDF `UserUnit`).
    pub unit_scale: f64,
    /// Clockwise rotation in degrees: `0`, `90`, `180`, or `270`.
    pub rotation: u32,
    /// `true` when source Y increases downward; `false` for Y-up (PDF default).
    pub y_down: bool,
}

impl PageGeometry {
    /// Construct standard Y-up page geometry.
    pub fn y_up(bounds: [f64; 4], unit_scale: f64, rotation: u32) -> Self {
        Self {
            bounds,
            unit_scale,
            rotation,
            y_down: false,
        }
    }

    /// Validate geometry bounds, unit scale, and rotation (mirrors `geometry_valid` in `src/fixed.c`).
    pub fn validate(&self) -> Result<()> {
        match Viewport::new(self, 1.0) {
            Ok(_) => Ok(()),
            Err(err) if err.status == crate::error::Status::Limit => {
                let extent = (self.bounds[2] - self.bounds[0]).max(self.bounds[3] - self.bounds[1]);
                let mut scale = if self.unit_scale < 1e-7 {
                    Limits::MAX_COORD
                } else {
                    1.0 / self.unit_scale
                };
                let scaled = extent * self.unit_scale;
                if scaled > 0.0 && scale * scaled > Limits::MAX_COORD {
                    scale = Limits::MAX_COORD / scaled;
                }
                Viewport::new(self, scale).map(|_| ())
            }
            Err(err) => Err(err),
        }
    }

    /// Natural page width in points after rotation and `unit_scale`.
    pub fn rotated_width(&self) -> f64 {
        let w = (self.bounds[2] - self.bounds[0]) * self.unit_scale;
        let h = (self.bounds[3] - self.bounds[1]) * self.unit_scale;
        if self.rotation.is_multiple_of(180) {
            w
        } else {
            h
        }
    }

    /// Natural page height in points after rotation and `unit_scale`.
    pub fn rotated_height(&self) -> f64 {
        let w = (self.bounds[2] - self.bounds[0]) * self.unit_scale;
        let h = (self.bounds[3] - self.bounds[1]) * self.unit_scale;
        if self.rotation.is_multiple_of(180) {
            h
        } else {
            w
        }
    }
}

/// Top-left, Y-down viewport dimensions and affine transforms (`exr_viewport`).
///
/// Matrix layout is `[a, b, c, d, e, f]`, mapping:
/// - `x' = a * x + c * y + e`
/// - `y' = b * x + d * y + f`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Scaled viewport width in pixels (may be fractional before `ceil`).
    pub width: f64,
    /// Scaled viewport height in pixels (may be fractional before `ceil`).
    pub height: f64,
    /// Source-page to viewport affine matrix.
    pub matrix: [f64; 6],
    /// Viewport to source-page inverse affine matrix.
    pub inverse: [f64; 6],
}

impl Viewport {
    /// Compute viewport size, forward matrix, and inverse matrix (`exr_viewport_create`).
    pub fn new(page: &PageGeometry, scale: f64) -> Result<Self> {
        let max_c = Limits::MAX_COORD;
        if !scale.is_finite()
            || scale <= 0.0
            || scale > max_c
            || !page.unit_scale.is_finite()
            || page.unit_scale <= 0.0
            || page.unit_scale > max_c
            || page.rotation > 270
            || !page.rotation.is_multiple_of(90)
        {
            return Err(Error::argument("Invalid page geometry, rotation or scale"));
        }
        for &coord in &page.bounds {
            if !coord.is_finite() || coord.abs() > max_c {
                return Err(Error::argument("Invalid page bounds"));
            }
        }
        if page.bounds[0] >= page.bounds[2] || page.bounds[1] >= page.bounds[3] {
            return Err(Error::argument("Empty page bounds"));
        }

        let factor = scale * page.unit_scale;
        let width = (page.bounds[2] - page.bounds[0]) * factor;
        let height = (page.bounds[3] - page.bounds[1]) * factor;
        if !width.is_finite()
            || !height.is_finite()
            || width <= 0.0
            || height <= 0.0
            || width > max_c
            || height > max_c
        {
            return Err(Error::limit(
                "Page viewport exceeds coordinate or precision budget",
            ));
        }

        let base = [
            factor,
            0.0,
            0.0,
            if page.y_down { factor } else { -factor },
            -page.bounds[0] * factor,
            (if page.y_down {
                -page.bounds[1]
            } else {
                page.bounds[3]
            }) * factor,
        ];

        let rotation = match page.rotation {
            0 => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            90 => [0.0, 1.0, -1.0, 0.0, height, 0.0],
            180 => [-1.0, 0.0, 0.0, -1.0, width, height],
            270 => [0.0, -1.0, 1.0, 0.0, 0.0, width],
            _ => unreachable!(),
        };

        let (vw, vh) = if page.rotation.is_multiple_of(180) {
            (width, height)
        } else {
            (height, width)
        };

        let matrix = [
            rotation[0] * base[0],
            rotation[1] * base[0],
            rotation[2] * base[3],
            rotation[3] * base[3],
            rotation[0] * base[4] + rotation[2] * base[5] + rotation[4],
            rotation[1] * base[4] + rotation[3] * base[5] + rotation[5],
        ];

        let det = matrix[0] * matrix[3] - matrix[1] * matrix[2];
        if !det.is_finite() || det == 0.0 {
            return Err(Error::limit(
                "Page viewport exceeds coordinate or precision budget",
            ));
        }

        let inverse = [
            matrix[3] / det,
            -matrix[1] / det,
            -matrix[2] / det,
            matrix[0] / det,
            -(matrix[3] / det * matrix[4] + (-matrix[2] / det) * matrix[5]),
            -((-matrix[1] / det) * matrix[4] + (matrix[0] / det) * matrix[5]),
        ];

        for &value in matrix.iter().chain(inverse.iter()) {
            if !value.is_finite() || value.abs() > max_c {
                return Err(Error::limit(
                    "Page viewport exceeds coordinate or precision budget",
                ));
            }
        }

        Ok(Self {
            width: vw,
            height: vh,
            matrix,
            inverse,
        })
    }

    /// Transform a point from source page space into viewport pixel space.
    pub fn transform_point(&self, x: f64, y: f64) -> (f64, f64) {
        apply_matrix(self.matrix, x, y)
    }

    /// Transform a point from viewport pixel space back into source page space.
    pub fn inverse_transform_point(&self, x: f64, y: f64) -> (f64, f64) {
        apply_matrix(self.inverse, x, y)
    }

    /// Ceil-rounded integer pixel dimensions `(width, height)`, enforcing `MAX_BITMAP_DIM`.
    pub fn pixel_size(&self) -> Result<(u32, u32)> {
        if self.width > f64::from(Limits::MAX_BITMAP_DIM)
            || self.height > f64::from(Limits::MAX_BITMAP_DIM)
        {
            return Err(Error::limit(format!(
                "Fixed page bitmap dimensions exceed {}",
                Limits::MAX_BITMAP_DIM
            )));
        }
        let w = self.width.ceil() as u32;
        let h = self.height.ceil() as u32;
        if w == 0 || h == 0 {
            return Err(Error::argument("Empty viewport pixel dimensions"));
        }
        Ok((w, h))
    }

    /// Return a translated viewport cropped to pixel rectangle `(x, y, width, height)`.
    pub fn crop_tile(&self, x: u32, y: u32, width: u32, height: u32) -> Result<Self> {
        let ceil_w = self.width.ceil();
        let ceil_h = self.height.ceil();
        if width == 0
            || height == 0
            || f64::from(x) >= self.width
            || f64::from(y) >= self.height
            || f64::from(width) > ceil_w - f64::from(x)
            || f64::from(height) > ceil_h - f64::from(y)
        {
            return Err(Error::argument("Tile is outside the scaled page"));
        }
        let mut matrix = self.matrix;
        matrix[4] -= f64::from(x);
        matrix[5] -= f64::from(y);
        let mut inverse = self.inverse;
        inverse[4] += self.inverse[0] * f64::from(x) + self.inverse[2] * f64::from(y);
        inverse[5] += self.inverse[1] * f64::from(x) + self.inverse[3] * f64::from(y);
        Ok(Self {
            width: f64::from(width).min(self.width - f64::from(x)),
            height: f64::from(height).min(self.height - f64::from(y)),
            matrix,
            inverse,
        })
    }
}

/// Apply affine matrix `[a, b, c, d, e, f]` to point `(x, y)`.
pub fn apply_matrix(m: [f64; 6], x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// Multiply two affine matrices in column-vector convention (`outer * inner`).
pub fn multiply_matrix(outer: [f64; 6], inner: [f64; 6]) -> [f64; 6] {
    [
        outer[0] * inner[0] + outer[2] * inner[1],
        outer[1] * inner[0] + outer[3] * inner[1],
        outer[0] * inner[2] + outer[2] * inner[3],
        outer[1] * inner[2] + outer[3] * inner[3],
        outer[0] * inner[4] + outer[2] * inner[5] + outer[4],
        outer[1] * inner[4] + outer[3] * inner[5] + outer[5],
    ]
}
