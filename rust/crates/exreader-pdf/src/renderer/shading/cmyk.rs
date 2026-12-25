// SPDX-License-Identifier: MIT
//! Display conversion for a single axis-aligned DeviceCMYK patch.
//!
//! Adjacent cells share their corner values. A centre correction vanishes
//! along each edge. Where the profile bends too sharply we transform the
//! actual texel instead. Keep the grid and thresholds in sync with
//! grid_patch in src/pdf_shading_mesh.c.

use super::{ColorSpace, EvalBudget, PdfShading, RenderingIntent, Result, ShadingKind};

type Inks = [f64; 4];
type Rgb = [f64; 3];
const CELLS: usize = 63;
const STEP: f64 = 1. / CELLS as f64;

/// Corners in texture order: top left, bottom left, bottom right, top right.
pub(super) struct Patch([Inks; 4]);

impl Patch {
    pub(super) fn regular(shading: &PdfShading) -> Option<Self> {
        let ShadingKind::PatchMesh {
            patches,
            function: None,
        } = &shading.kind
        else {
            return None;
        };
        let [patch] = patches.as_slice() else {
            return None;
        };
        if !matches!(shading.color_space, ColorSpace::DeviceCMYK)
            || patch.c.iter().all(|c| *c == patch.c[0])
            || patch.c.iter().flatten().any(|v| !(0.0..=1.0).contains(v))
        {
            return None;
        }
        let p = &patch.p;
        let [x, y] = p[0][0];
        let (ux, uy) = (p[0][3][0] - x, p[0][3][1] - y);
        let (vx, vy) = (p[3][0][0] - x, p[3][0][1] - y);
        if !((ux != 0. && uy == 0. && vx == 0. && vy != 0.)
            || (ux == 0. && uy != 0. && vx != 0. && vy == 0.))
        {
            return None;
        }
        for (v, row) in p.iter().enumerate() {
            for (u, &[px, py]) in row.iter().enumerate() {
                let (u, v) = (u as f64, v as f64);
                if (px - x - (ux * u + vx * v) / 3.).abs() > 1e-10 * (ux.abs() + vx.abs())
                    || (py - y - (uy * u + vy * v) / 3.).abs() > 1e-10 * (uy.abs() + vy.abs())
                {
                    return None;
                }
            }
        }

        let mut corners = [[0.; 4]; 4];
        let mid = [x + f64::midpoint(ux, vx), y + f64::midpoint(uy, vy)];
        for ([cx, cy], color) in [p[0][0], p[3][0], p[3][3], p[0][3]]
            .into_iter()
            .zip(&patch.c)
        {
            let index = match (cx < mid[0], cy < mid[1]) {
                (true, true) => 0,
                (true, false) => 1,
                (false, false) => 2,
                (false, true) => 3,
            };
            corners[index] = color.as_slice().try_into().ok()?;
        }
        Some(Self(corners))
    }

    fn inks(&self, u: f64, v: f64) -> Inks {
        let [a, b, c, d] = &self.0;
        std::array::from_fn(|k| {
            (1. - u) * (1. - v) * a[k] + (1. - u) * v * b[k] + u * v * c[k] + u * (1. - v) * d[k]
        })
    }

    pub(super) fn render(
        &self,
        [width, height]: [f64; 2],
        intent: RenderingIntent,
        budget: &mut EvalBudget<'_>,
    ) -> Result<Texture> {
        let (dx, dy) = (1. / width, 1. / height);
        let (width, height) = (width as usize, height as usize);
        let mut pixels = vec![[0; 3]; width * height];
        let mut row = [[0.; 3]; CELLS + 1];
        let mut next = row;
        let mut sample = |x: f64, y: f64| budget.profiles.device_cmyk(self.inks(x, y), intent);
        for (i, c) in row.iter_mut().enumerate() {
            *c = sample(i as f64 * STEP, 0.)?;
        }
        for j in 0..CELLS {
            budget.check()?;
            let mut sample = |x: f64, y: f64| budget.profiles.device_cmyk(self.inks(x, y), intent);
            for (i, c) in next.iter_mut().enumerate() {
                *c = sample(i as f64 * STEP, (j + 1) as f64 * STEP)?;
            }
            for i in 0..CELLS {
                let (a, b, c, d) = (row[i], row[i + 1], next[i], next[i + 1]);
                let mid = sample(0.5 * STEP + i as f64 * STEP, (j as f64 + 0.5) * STEP)?;
                let error: Rgb =
                    std::array::from_fn(|k| mid[k] - 0.25 * (a[k] + b[k] + c[k] + d[k]));
                let exact = (0..3).any(|k| {
                    error[k].abs() > 0.45 / 255.
                        || (a[k] - d[k]).abs() > 12. / 255.
                        || (b[k] - c[k]).abs() > 12. / 255.
                });
                let left = start(i, width);
                for y in start(j, height)..start(j + 1, height) {
                    let py = (y as f64 + 0.5) * dy;
                    let v = py * CELLS as f64 - j as f64;
                    for x in left..start(i + 1, width) {
                        let rgb = if exact {
                            sample((left as f64 + 0.5) * dx + (x - left) as f64 * dx, py)?
                        } else {
                            let u = (x as f64 + 0.5) * dx * CELLS as f64 - i as f64;
                            std::array::from_fn(|k| {
                                let base = a[k] + v * (c[k] - a[k]);
                                let slope = b[k] + v * (d[k] - b[k]) - base;
                                let correction = error[k] * 16. * v * (1. - v);
                                base + u * (slope + (1. - u) * correction)
                            })
                        };
                        pixels[y * width + x] = rgb.map(|c| (c * 255. + 0.5) as u8);
                    }
                }
            }
            std::mem::swap(&mut row, &mut next);
        }
        Ok(Texture { width, pixels })
    }
}

// First texel whose centre is in this cell.
fn start(index: usize, length: usize) -> usize {
    (2 * index * length + CELLS - 1) / (2 * CELLS)
}

pub(super) struct Texture {
    width: usize,
    pixels: Vec<[u8; 3]>,
}

impl Texture {
    pub(super) fn rgb(&self, x: usize, y: usize) -> [u8; 3] {
        self.pixels[y * self.width + x]
    }
}
