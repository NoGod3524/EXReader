// SPDX-License-Identifier: MIT

//! ISO 32000-1 PDF shading evaluation for Types 1 through 7:
//! - Type 1: Function-based shading
//! - Type 2: Axial shading
//! - Type 3: Radial shading
//! - Type 4: Free-form Gouraud-shaded triangle mesh
//! - Type 5: Lattice-form Gouraud-shaded triangle mesh
//! - Type 6: Coons patch mesh (converted to bicubic tensor-product patches)
//! - Type 7: Tensor-product patch mesh
//!
//! All shadings evaluate through [`PdfPaintSource`] in the active compositing
//! space (`GROUP_RGB` or native `GROUP_CMYK`), with strict validation of
//! dictionaries, streams, domains, coordinates, and functions.

#![allow(clippy::many_single_char_names)]

use std::sync::Arc;

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::viewport::apply_matrix;
use hayro_syntax::object::{Array, Dict, MaybeRef, Object, ObjectIdentifier, Stream};

use super::color::{ColorSpace, EvaluatedColor, RenderingIntent, rgb_to_gray_srgb};
use super::function::{EvalBudget, PdfFunction};
use super::surface::{
    GROUP_CMYK, GROUP_RGB, IDENTITY, PdfPaintSample, PdfPaintSource, convert_space, inverse_matrix,
};

mod cmyk;

const MAX_MESH_PRIMITIVES: usize = 262_144;
const MAX_PATCH_SUBDIV_DEPTH: u32 = 12;
const MAX_MESH_TRIANGLES: usize = 524_288;

/// One or an array of PDF functions mapping domain inputs to color space components.
#[derive(Clone, Debug)]
pub(crate) enum ShadingFunction {
    Single(PdfFunction),
    Array(Vec<PdfFunction>),
}

impl ShadingFunction {
    pub(crate) fn parse(
        dict: &Dict<'_>,
        expected_in: usize,
        expected_out: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let obj = dict
            .get::<Object<'_>>(b"Function")
            .ok_or_else(|| Error::format("Missing shading Function"))?;
        match obj {
            Object::Array(arr) => {
                let mut funcs = Vec::new();
                for (idx, item) in arr.iter::<Object<'_>>().enumerate() {
                    if idx >= 4 {
                        return Err(Error::limit("Shading function array exceeds 4 entries"));
                    }
                    let id = arr.raw_iter().nth(idx).and_then(|raw| match raw {
                        MaybeRef::Ref(r) => Some(ObjectIdentifier::from(r)),
                        MaybeRef::NotRef(_) => None,
                    });
                    let f = PdfFunction::from_object(&item, id, control)?;
                    if f.num_inputs() != expected_in || f.num_outputs() != 1 {
                        return Err(Error::format("Shading function array entry arity mismatch"));
                    }
                    funcs.push(f);
                }
                if funcs.len() != expected_out {
                    return Err(Error::format("Shading function array length mismatch"));
                }
                Ok(Self::Array(funcs))
            }
            Object::Dict(_) | Object::Stream(_) => {
                let f = PdfFunction::from_dict_entry(dict, b"Function", control)?;
                if f.num_inputs() != expected_in || f.num_outputs() != expected_out {
                    return Err(Error::format("Shading function arity mismatch"));
                }
                Ok(Self::Single(f))
            }
            _ => Err(Error::format("Invalid shading Function object")),
        }
    }

    pub(crate) fn parse_optional(
        dict: &Dict<'_>,
        expected_in: usize,
        expected_out: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Self>> {
        match dict.get::<Object<'_>>(b"Function") {
            None | Some(Object::Null(_)) => Ok(None),
            Some(_) => Ok(Some(Self::parse(dict, expected_in, expected_out, control)?)),
        }
    }

    pub(crate) fn eval(
        &self,
        inputs: &[f64],
        out: &mut [f64],
        budget: &mut EvalBudget<'_>,
    ) -> Result<()> {
        match self {
            Self::Single(f) => f.eval(inputs, out, budget),
            Self::Array(funcs) => {
                for (f, dst) in funcs.iter().zip(out.iter_mut()) {
                    let mut single = [0.0f64; 1];
                    f.eval(inputs, &mut single, budget)?;
                    *dst = single[0];
                }
                Ok(())
            }
        }
    }
}

/// Parsed and validated PDF shading object (Types 1..=7).
#[derive(Clone, Debug)]
pub(crate) struct PdfShading {
    pub color_space: ColorSpace,
    pub intent: RenderingIntent,
    pub background: Option<EvaluatedColor>,
    pub bbox: Option<[f64; 4]>,
    pub kind: ShadingKind,
}

/// Normalize both ends of an axial shading before taking their
/// difference. Moving the division after the subtraction can change
/// the rounded color of an entire line at a half-byte boundary.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AxialProjection {
    coords: [f64; 4],
    scale: f64,
    origin: [f64; 2],
    unit: [f64; 2],
    length: f64,
}

impl AxialProjection {
    fn new(coords: [f64; 4]) -> Result<Self> {
        let scale = coords.into_iter().map(f64::abs).fold(0., f64::max);
        if scale == 0. || coords[..2] == coords[2..] {
            return Err(Error::format("Degenerate axial shading Coords"));
        }
        Self::normalized(coords, scale)
    }

    fn normalized(coords: [f64; 4], scale: f64) -> Result<Self> {
        let [x, y, x1, y1] = coords.map(|v| v / scale);
        let (dx, dy) = (x1 - x, y1 - y);
        let squared = dx * dx + dy * dy;
        let length = if squared > 1e-280 {
            squared.sqrt()
        } else {
            dx.hypot(dy)
        };
        if length == 0. {
            return Err(Error::limit(
                "PDF axial shading exceeds coordinate precision",
            ));
        }
        Ok(Self {
            coords,
            scale,
            origin: [x, y],
            unit: [dx / length, dy / length],
            length,
        })
    }

    fn parameter(&self, x: f64, y: f64) -> Result<f64> {
        let scaled;
        let axis = if x.abs() > self.scale || y.abs() > self.scale {
            scaled = Self::normalized(self.coords, self.scale.max(x.abs()).max(y.abs()))?;
            &scaled
        } else {
            self
        };
        let dx = x / axis.scale - axis.origin[0];
        let dy = y / axis.scale - axis.origin[1];
        let t = (dx * axis.unit[0] + dy * axis.unit[1]) / axis.length;
        if !t.is_finite() {
            return Err(Error::limit(
                "PDF axial shading exceeds coordinate precision",
            ));
        }
        Ok(t)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ShadingKind {
    FunctionBased {
        domain: [f64; 4],
        inv_matrix: Option<[f64; 6]>,
        function: ShadingFunction,
    },
    Axial {
        axis: AxialProjection,
        domain: [f64; 2],
        extend: [bool; 2],
        function: ShadingFunction,
    },
    Radial {
        cone: RadialCone,
        domain: [f64; 2],
        extend: [bool; 2],
        function: ShadingFunction,
    },
    GouraudMesh {
        triangles: Vec<MeshTriangle>,
        function: Option<ShadingFunction>,
    },
    PatchMesh {
        patches: Vec<TensorPatch>,
        function: Option<ShadingFunction>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct MeshVertex {
    pub x: f64,
    pub y: f64,
    pub components: Vec<f64>,
}

#[derive(Clone, Debug)]
pub(crate) struct MeshTriangle {
    pub v: [MeshVertex; 3],
}

/// 4x4 bicubic Bézier tensor-product patch `p[row][col]` where `row` is along `v`
/// and `col` is along `u`, plus four corner color arrays `(c00, c01, c11, c10)`
/// corresponding to `(u=0,v=0), (u=0,v=1), (u=1,v=1), (u=1,v=0)`.
#[derive(Clone, Debug)]
pub(crate) struct TensorPatch {
    pub p: [[[f64; 2]; 4]; 4],
    pub c: [Vec<f64>; 4],
}

impl PdfShading {
    pub(crate) fn from_object(
        obj: &Object<'_>,
        resources: &Dict<'_>,
        intent: RenderingIntent,
        budget: &mut EvalBudget<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let (dict, stream) = match obj {
            Object::Dict(d) => (d, None),
            Object::Stream(s) => (s.dict(), Some(s)),
            _ => return Err(Error::format("PDF shading must be a dictionary or stream")),
        };
        let shading_type = parse_shading_type(dict)?;
        if !(1..=7).contains(&shading_type) {
            return Err(Error::unsupported("Unsupported PDF ShadingType"));
        }
        let cs_obj = dict
            .get::<Object<'_>>(b"ColorSpace")
            .ok_or_else(|| Error::format("Missing shading ColorSpace"))?;
        let color_space =
            ColorSpace::from_object(&cs_obj, resources, &mut budget.profiles, control)?;
        if matches!(
            color_space,
            ColorSpace::Pattern { .. } | ColorSpace::Indexed { .. }
        ) {
            return Err(Error::format(
                "Shading ColorSpace cannot be Pattern or Indexed",
            ));
        }
        let n_comp = color_space.num_components();
        let background = match dict.get::<Object<'_>>(b"Background") {
            None | Some(Object::Null(_)) => None,
            Some(Object::Array(a)) => {
                let nums = parse_finite_numbers(&a)?;
                if nums.len() != n_comp {
                    return Err(Error::format("Shading Background component count mismatch"));
                }
                Some(color_space.eval(&nums, intent, budget)?)
            }
            Some(_) => return Err(Error::format("Invalid shading Background")),
        };
        let bbox = parse_optional_bbox(dict)?;
        if let Some(aa) = dict.get::<Object<'_>>(b"AntiAlias")
            && !matches!(aa, Object::Boolean(_) | Object::Null(_))
        {
            return Err(Error::format("Invalid shading AntiAlias"));
        }

        let kind = match shading_type {
            1 => parse_type1(dict, n_comp, control)?,
            2 => parse_type2(dict, n_comp, control)?,
            3 => parse_type3(dict, n_comp, control)?,
            4 => {
                let s = stream.ok_or_else(|| Error::format("Type 4 shading must be a stream"))?;
                parse_type4(dict, s, n_comp, control)?
            }
            5 => {
                let s = stream.ok_or_else(|| Error::format("Type 5 shading must be a stream"))?;
                parse_type5(dict, s, n_comp, control)?
            }
            6 => {
                let s = stream.ok_or_else(|| Error::format("Type 6 shading must be a stream"))?;
                parse_type6_or_7(dict, s, n_comp, false, control)?
            }
            7 => {
                let s = stream.ok_or_else(|| Error::format("Type 7 shading must be a stream"))?;
                parse_type6_or_7(dict, s, n_comp, true, control)?
            }
            _ => unreachable!(),
        };

        Ok(Self {
            color_space,
            intent,
            background,
            bbox,
            kind,
        })
    }

    /// Finite box around the shading geometry in shading space. Axial and
    /// radial extensions are infinite and therefore not part of it.
    fn geometry_bounds(&self) -> Option<[f64; 4]> {
        let mut region = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut add = |x: f64, y: f64| {
            region = [
                region[0].min(x),
                region[1].min(y),
                region[2].max(x),
                region[3].max(y),
            ];
        };
        match &self.kind {
            ShadingKind::FunctionBased {
                domain, inv_matrix, ..
            } => {
                let matrix = inverse_matrix((*inv_matrix)?).ok().flatten()?;
                for x in &domain[..2] {
                    for y in &domain[2..] {
                        let (px, py) = apply_matrix(matrix, *x, *y);
                        add(px, py);
                    }
                }
            }
            ShadingKind::Axial { axis, .. } => {
                // A strip as wide as the axis is long on either side.
                let [x0, y0, x1, y1] = axis.coords;
                let (dx, dy) = (x1 - x0, y1 - y0);
                for (x, y) in [(x0, y0), (x1, y1)] {
                    add(x - dy, y + dx);
                    add(x + dy, y - dx);
                }
            }
            ShadingKind::Radial { cone, .. } => {
                let [x0, y0, r0, x1, y1, r1] = cone.coords;
                for (x, y, r) in [(x0, y0, r0), (x1, y1, r1)] {
                    add(x - r, y - r);
                    add(x + r, y + r);
                }
            }
            ShadingKind::GouraudMesh { triangles, .. } => {
                for v in triangles.iter().flat_map(|t| &t.v) {
                    add(v.x, v.y);
                }
            }
            ShadingKind::PatchMesh { patches, .. } => {
                for [x, y] in patches.iter().flat_map(|patch| patch.p.iter().flatten()) {
                    add(*x, *y);
                }
            }
        }
        if let Some(b) = self.bbox {
            region = [
                region[0].max(b[0]),
                region[1].max(b[1]),
                region[2].min(b[2]),
                region[3].min(b[3]),
            ];
        }
        region.iter().all(|v| v.is_finite()).then_some(region)
    }

    /// Finite box around the raw mesh geometry in shading space, without
    /// intersecting `/BBox`, so bilinear mesh texel grids match the mesh's own
    /// vertex/control-point extent even when `/BBox` clips it at an angle.
    fn mesh_bounds(&self) -> Option<[f64; 4]> {
        let mut region = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut add = |x: f64, y: f64| {
            region = [
                region[0].min(x),
                region[1].min(y),
                region[2].max(x),
                region[3].max(y),
            ];
        };
        match &self.kind {
            ShadingKind::GouraudMesh { triangles, .. } => {
                for v in triangles.iter().flat_map(|t| &t.v) {
                    add(v.x, v.y);
                }
            }
            ShadingKind::PatchMesh { patches, .. } => {
                for [x, y] in patches.iter().flat_map(|patch| patch.p.iter().flatten()) {
                    add(*x, *y);
                }
            }
            _ => return None,
        }
        region.iter().all(|v| v.is_finite()).then_some(region)
    }

    /// Build a [`PdfPaintSource`] bound to the given shading-to-device transform.
    ///
    /// When `use_background` is true (Shading Pattern `/PatternType 2`), points
    /// outside the shading geometry/bbox fall back to `/Background` if present.
    /// For direct `sh` painting, `use_background` is false per ISO 32000-1.
    pub(crate) fn sampler<'s, 'b, 'c>(
        &'s self,
        shading_to_device: [f64; 6],
        gray_group: bool,
        use_background: bool,
        destination: u32,
        budget: &'b mut EvalBudget<'c>,
    ) -> Result<ShadingSampler<'s, 'b, 'c>> {
        // Native ink groups must preserve the individual separations. The
        // display grid applies only to the built-in DeviceCMYK profile.
        let regular = if cfg!(any(feature = "icc", feature = "portable-icc"))
            && destination == GROUP_RGB
            && !gray_group
        {
            cmyk::Patch::regular(self)
        } else {
            None
        };
        let mesh = self
            .mesh_bounds()
            .map(|bounds| MeshGrid::new(bounds, shading_to_device, regular.is_some()))
            .transpose()?
            .flatten();
        let texture = match (regular, mesh) {
            (Some(patch), Some(grid)) => Some(patch.render(grid.size, self.intent, budget)?),
            _ => None,
        };
        let accel = match &self.kind {
            _ if mesh.is_none() || texture.is_some() => None,
            ShadingKind::GouraudMesh { triangles, .. } => Some(MeshAccel::from_triangles(
                triangles,
                shading_to_device,
                budget,
            )?),
            ShadingKind::PatchMesh { patches, .. } => {
                Some(MeshAccel::from_patches(patches, shading_to_device, budget)?)
            }
            _ => None,
        };
        let inv_shading_to_device = inverse_matrix(shading_to_device).ok().flatten();
        let bbox_clip = self.bbox.map(|bbox| BBoxClip::new(bbox, shading_to_device));
        Ok(ShadingSampler {
            shading: self,
            axial_cache: std::collections::HashMap::new(),
            gradient_table: None,
            fn_cache: std::collections::HashMap::new(),
            shading_to_device,
            inv_shading_to_device,
            bbox_clip,
            pixel_cache: None,
            gray_group,
            use_background,
            mesh,
            texture,
            accel,
            budget,
        })
    }
}

const FUNCTION_GRID: f64 = 512.0;
const FUNCTION_CACHE_LIMIT: usize = 4096;
const QUARTER_TAPS: [(f64, f64); 4] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];

/// Precomputed device-space geometric clip for a shading `/BBox`.
///
/// Axis-aligned device rectangles compute exact pixel overlap; rotated or
/// sheared boxes integrate exact horizontal spans on four sub-scanlines per
/// pixel (`y + 0.125, 0.375, 0.625, 0.875`).
#[derive(Clone, Copy, Debug)]
enum BBoxClip {
    Empty,
    AxisAligned {
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
    },
    Quad {
        corners: [(f64, f64); 4],
        min_x: f64,
        min_y: f64,
        max_x: f64,
        max_y: f64,
    },
    FallbackShadingSpace,
}

impl BBoxClip {
    #[allow(clippy::float_cmp)]
    fn new(bbox: [f64; 4], m: [f64; 6]) -> Self {
        if bbox[0] >= bbox[2] || bbox[1] >= bbox[3] {
            return Self::Empty;
        }
        let corners = [
            apply_matrix(m, bbox[0], bbox[1]),
            apply_matrix(m, bbox[2], bbox[1]),
            apply_matrix(m, bbox[2], bbox[3]),
            apply_matrix(m, bbox[0], bbox[3]),
        ];
        if !corners.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
            return Self::FallbackShadingSpace;
        }
        let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = corners;
        let area2 = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
        if !area2.is_finite() {
            return Self::FallbackShadingSpace;
        }
        if area2 == 0.0 {
            return Self::Empty;
        }
        if x0 == x1 && y1 == y2 && x2 == x3 && y3 == y0
            || y0 == y1 && x1 == x2 && y2 == y3 && x3 == x0
        {
            return Self::AxisAligned {
                left: x0.min(x2),
                top: y0.min(y2),
                right: x0.max(x2),
                bottom: y0.max(y2),
            };
        }
        let min_x = x0.min(x1).min(x2).min(x3);
        let max_x = x0.max(x1).max(x2).max(x3);
        let min_y = y0.min(y1).min(y2).min(y3);
        let max_y = y0.max(y1).max(y2).max(y3);
        Self::Quad {
            corners,
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    fn pixel_coverage(&self, px: f64, py: f64) -> Option<u8> {
        match *self {
            Self::Empty => Some(0),
            Self::FallbackShadingSpace => None,
            Self::AxisAligned {
                left,
                top,
                right,
                bottom,
            } => {
                let w = (right.min(px + 1.0) - left.max(px)).max(0.0);
                let h = (bottom.min(py + 1.0) - top.max(py)).max(0.0);
                if w == 0.0 || h == 0.0 {
                    return Some(0);
                }
                if w >= 1.0 && h >= 1.0 {
                    return Some(255);
                }
                Some((w * h * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8)
            }
            Self::Quad {
                corners,
                min_x,
                min_y,
                max_x,
                max_y,
            } => {
                if px + 1.0 <= min_x || px >= max_x || py + 1.0 <= min_y || py >= max_y {
                    return Some(0);
                }
                let mut cov = 0.0f32;
                for sub in 0..4u32 {
                    let sy = py + 0.125 + 0.25 * f64::from(sub);
                    let mut crossings = [(0.0f64, 0i32); 4];
                    let mut n = 0usize;
                    for i in 0..4 {
                        let p = corners[i];
                        let q = corners[(i + 1) & 3];
                        let (a, b, winding) = if p.1 <= q.1 { (p, q, 1) } else { (q, p, -1) };
                        if a.1 <= sy && sy < b.1 {
                            let cx = a.0 + (sy - a.1) / (b.1 - a.1) * (b.0 - a.0);
                            crossings[n] = (cx, winding);
                            n += 1;
                        }
                    }
                    if n <= 1 {
                        continue;
                    }
                    crossings[..n].sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                    let mut winding = 0i32;
                    for pair in crossings[..n].windows(2) {
                        winding += pair[0].1;
                        if winding != 0 {
                            let l = pair[0].0.clamp(px, px + 1.0);
                            let r = pair[1].0.clamp(px, px + 1.0);
                            if r > l {
                                cov += (r - l) as f32;
                            }
                        }
                    }
                }
                if cov >= 4.0 {
                    Some(255)
                } else {
                    Some(
                        (f64::from(cov) * 255.0 / 4.0 + 0.5)
                            .floor()
                            .clamp(0.0, 255.0) as u8,
                    )
                }
            }
        }
    }
}

fn is_quarter_tap(dev_x: f64, dev_y: f64) -> Option<(f64, f64)> {
    if !dev_x.is_finite() || !dev_y.is_finite() {
        return None;
    }
    let px = dev_x.floor();
    let py = dev_y.floor();
    if px.abs() > 1e15 || py.abs() > 1e15 {
        return None;
    }
    let fx = dev_x - px;
    let fy = dev_y - py;
    let ok_x = (fx - 0.25).abs() < 1e-6 || (fx - 0.75).abs() < 1e-6;
    let ok_y = (fy - 0.25).abs() < 1e-6 || (fy - 0.75).abs() < 1e-6;
    (ok_x && ok_y).then_some((px, py))
}

/// The texels span the decoded mesh, independently of /BBox and tile origin.
/// Keeping the normalized inverse avoids two extra round trips through
/// shading space at a half-byte interpolation boundary.
#[derive(Clone, Copy)]
struct MeshGrid {
    origin: [f64; 2],
    span: [f64; 2],
    size: [f64; 2],
    inverse: [f64; 6],
}

impl MeshGrid {
    fn new([x, y, r, b]: [f64; 4], m: [f64; 6], regular: bool) -> Result<Option<Self>> {
        let (w, h) = (r - x, b - y);
        if w <= 0. || h <= 0. {
            return Ok(None);
        }
        let (tx, ty) = apply_matrix(m, x, y);
        let matrix = [m[0] * w, m[1] * w, m[2] * h, m[3] * h, tx, ty];
        if matrix.iter().any(|v| !v.is_finite() || v.abs() > 1e7) {
            return Err(Error::limit("PDF mesh device transform exceeds budget"));
        }
        let Some(inverse) = super::surface::texture_inverse(matrix)? else {
            return Ok(None);
        };
        let extent = |n: f64, ax: f64, ay: f64| {
            let minimum = if regular { 256. } else { n / w.max(h) * 1024. };
            minimum.max(ax.hypot(ay)).ceil().clamp(1., 1024.)
        };
        Ok(Some(Self {
            origin: [x, y],
            span: [w, h],
            size: [
                extent(w, matrix[0], matrix[1]),
                extent(h, matrix[2], matrix[3]),
            ],
            inverse,
        }))
    }
}

/// Unnormalized premultiplied channel and alpha sums in byte units.
#[derive(Default)]
struct MeshTap {
    color: [f64; 4],
    alpha: f64,
}

impl MeshTap {
    fn add(&mut self, sample: PdfPaintSample, weight: f64) {
        let alpha = weight * sample.shape * 255.;
        self.alpha += alpha;
        for (dst, c) in self.color.iter_mut().zip(sample.components) {
            *dst += alpha * (c.clamp(0., 1.) * 255. + 0.5).floor();
        }
    }
}

/// One page owns these tables. A named color space can resolve differently
/// inside a Form, so a shading dictionary alone cannot identify a ramp.
#[derive(Default)]
pub(super) struct GradientCache<'doc>(std::collections::VecDeque<Gradient<'doc>>);

struct Gradient<'doc> {
    dict: &'doc [u8],
    resources: &'doc [u8],
    intent: RenderingIntent,
    gray: bool,
    space: u32,
    table: Arc<[PdfPaintSample]>,
}

/// Active paint sampler for one shading invocation.
pub(crate) struct ShadingSampler<'s, 'b, 'c> {
    shading: &'s PdfShading,
    axial_cache: std::collections::HashMap<(u64, u32), PdfPaintSample>,
    gradient_table: Option<(u32, Arc<[PdfPaintSample]>)>,
    fn_cache: std::collections::HashMap<(u32, u32, u32), [f64; 4]>,
    shading_to_device: [f64; 6],
    inv_shading_to_device: Option<[f64; 6]>,
    bbox_clip: Option<BBoxClip>,
    pixel_cache: Option<(i64, i64, u32, PdfPaintSample)>,
    gray_group: bool,
    use_background: bool,
    mesh: Option<MeshGrid>,
    texture: Option<cmyk::Texture>,
    accel: Option<MeshAccel>,
    budget: &'b mut EvalBudget<'c>,
}

impl ShadingSampler<'_, '_, '_> {
    fn pack_color(&self, eval: EvaluatedColor, space: u32) -> PdfPaintSample {
        if eval.is_none {
            return PdfPaintSample {
                components: [0.0; 4],
                shape: 0.0,
                opacity: 0.0,
            };
        }
        let mut c = eval;
        if self.gray_group {
            c = EvaluatedColor::from_rgb([rgb_to_gray_srgb(c.rgb); 3]);
        }
        let components = if space == GROUP_CMYK {
            if let Some(cmyk) = c.cmyk {
                cmyk
            } else {
                convert_space([c.rgb[0], c.rgb[1], c.rgb[2], 0.0], GROUP_RGB, GROUP_CMYK)
            }
        } else {
            [c.rgb[0], c.rgb[1], c.rgb[2], 0.0]
        };
        PdfPaintSample {
            components,
            shape: 1.0,
            opacity: 1.0,
        }
    }

    fn uncovered(&self, space: u32) -> PdfPaintSample {
        if self.use_background
            && let Some(bg) = self.shading.background
        {
            return self.pack_color(bg, space);
        }
        PdfPaintSample {
            components: [0.0; 4],
            shape: 0.0,
            opacity: 0.0,
        }
    }

    fn eval_color_components(&mut self, comp: &[f64], space: u32) -> Result<PdfPaintSample> {
        let shading = self.shading;
        let c = shading
            .color_space
            .eval(comp, shading.intent, self.budget)?;
        Ok(self.pack_color(c, space))
    }

    fn eval_param_1d(
        &mut self,
        function: &ShadingFunction,
        t: f64,
        space: u32,
    ) -> Result<PdfPaintSample> {
        let n = self.shading.color_space.num_components();
        let mut out = [0.0f64; 32];
        function.eval(&[t], &mut out[..n], self.budget)?;
        self.eval_color_components(&out[..n], space)
    }

    /// A direct axial or radial paint uses 512 endpoint-inclusive samples in
    /// compositing space. Evaluate the full domain before drawing so an
    /// invalid tint cannot disappear just because the page is clipped.
    pub(super) fn prepare_gradient<'doc>(
        &mut self,
        space: u32,
        source: &Object<'doc>,
        resources: &Dict<'doc>,
        cache: &mut GradientCache<'doc>,
    ) -> Result<()> {
        let (ShadingKind::Axial {
            domain, function, ..
        }
        | ShadingKind::Radial {
            domain, function, ..
        }) = &self.shading.kind
        else {
            return Ok(());
        };
        // Shading dictionaries and resource bytes borrow from the same
        // XRef for this page. Only their color state affects the ramp,
        // independently of the CTM, clip, opacity and pattern background.
        self.budget.check()?;
        let dict = match source {
            Object::Dict(d) => d.data(),
            Object::Stream(s) => s.dict().data(),
            _ => return Err(Error::format("Invalid PDF gradient")),
        };
        let resources = resources
            .get::<Dict<'doc>>(b"ColorSpace")
            .map_or(&[][..], |d| d.data());
        let intent = self.shading.intent;
        if let Some(ramp) = cache.0.iter().find(|ramp| {
            std::ptr::eq(ramp.dict, dict)
                && std::ptr::eq(ramp.resources, resources)
                && ramp.intent == intent
                && ramp.gray == self.gray_group
                && ramp.space == space
        }) {
            self.gradient_table = Some((space, ramp.table.clone()));
            return Ok(());
        }
        let mut colors = Vec::with_capacity(512);
        let n = self.shading.color_space.num_components();
        let mut previous = [0.0f64; 32];
        let mut components = [0.0f64; 32];
        for i in 0..512 {
            self.budget.check()?;
            let t = f64::from(i) / 511.;
            let input = domain[0] * (1. - t) + domain[1] * t;
            function.eval(&[input], &mut components[..n], self.budget)?;
            // A stitching interval may describe a constant tint. Only reuse
            // the conversion for bit-identical inputs after evaluating the
            // shading function: tint programs may be discontinuous.
            if i > 0
                && previous[..n]
                    .iter()
                    .zip(&components[..n])
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            {
                colors.push(colors[colors.len() - 1]);
                continue;
            }
            previous[..n].copy_from_slice(&components[..n]);
            let mut sample = self.eval_color_components(&components[..n], space)?;
            if space == GROUP_CMYK {
                sample.components = sample
                    .components
                    .map(|v| (v.clamp(0., 1.) * 255.).round() / 255.);
            }
            colors.push(sample);
        }
        // Bound this page to 16 ramps (384 KiB of samples).
        let table: Arc<[PdfPaintSample]> = colors.into();
        if cache.0.len() == 16 {
            cache.0.pop_front();
        }
        cache.0.push_back(Gradient {
            dict,
            resources,
            intent,
            gray: self.gray_group,
            space,
            table: table.clone(),
        });
        self.gradient_table = Some((space, table));
        Ok(())
    }

    /// The prepared color at a position between the two ends of a gradient,
    /// with components scaled to `[0.0, 255.0]`.
    fn tabled(&self, position: f64, space: u32) -> Option<PdfPaintSample> {
        let (group, table) = self.gradient_table.as_ref()?;
        if *group != space {
            return None;
        }
        let position = position.clamp(0., 1.) * 511.;
        let index = (position as usize).min(510);
        let fraction = position - index as f64;
        let (a, b) = (table[index], table[index + 1]);
        let mix = |lo: f64, hi: f64| lo * (1. - fraction) + hi * fraction;
        Some(PdfPaintSample {
            components: std::array::from_fn(|k| {
                mix(a.components[k], b.components[k]).clamp(0., 1.) * 255.
            }),
            shape: mix(a.shape, b.shape),
            opacity: mix(a.opacity, b.opacity),
        })
    }

    fn eval_function_texel(
        &mut self,
        domain: [f64; 4],
        function: &ShadingFunction,
        ix: u32,
        iy: u32,
        space: u32,
    ) -> Result<[f64; 4]> {
        let key = (ix, iy, space);
        if let Some(&bytes) = self.fn_cache.get(&key) {
            return Ok(bytes);
        }
        let u_frac = (f64::from(ix) + 0.5) / FUNCTION_GRID;
        let v_frac = (f64::from(iy) + 0.5) / FUNCTION_GRID;
        let su = domain[0] * (1.0 - u_frac) + domain[1] * u_frac;
        let sv = domain[2] * (1.0 - v_frac) + domain[3] * v_frac;
        let n = self.shading.color_space.num_components();
        let mut out = [0.0f64; 32];
        function.eval(&[su, sv], &mut out[..n], self.budget)?;
        let sample = self.eval_color_components(&out[..n], space)?;
        let bytes = sample
            .components
            .map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5).floor());
        if self.fn_cache.len() >= FUNCTION_CACHE_LIMIT {
            self.fn_cache.clear();
        }
        self.fn_cache.insert(key, bytes);
        Ok(bytes)
    }

    /// Evaluate a single unclipped sample with components scaled in `[0.0, 255.0]`
    /// so four quarter-pixel taps can be averaged without intermediate `1/255`
    /// rounding loss on half-integer ties.
    #[allow(clippy::float_cmp)] // Zero-width domains are exact in the file.
    fn sample_unclipped_scaled(&mut self, x: f64, y: f64, space: u32) -> Result<PdfPaintSample> {
        match &self.shading.kind {
            ShadingKind::FunctionBased {
                domain,
                inv_matrix,
                function,
            } => {
                if domain[0] == domain[1] || domain[2] == domain[3] {
                    let s = self.uncovered(space);
                    return Ok(PdfPaintSample {
                        components: s.components.map(|c| c * 255.0),
                        ..s
                    });
                }
                let Some(inv) = *inv_matrix else {
                    let s = self.uncovered(space);
                    return Ok(PdfPaintSample {
                        components: s.components.map(|c| c * 255.0),
                        ..s
                    });
                };
                let (u, v) = apply_matrix(inv, x, y);
                let nu = (u - domain[0]) / (domain[1] - domain[0]);
                let nv = (v - domain[2]) / (domain[3] - domain[2]);
                if !(0.0..1.0).contains(&nu) || !(0.0..1.0).contains(&nv) {
                    let s = self.uncovered(space);
                    return Ok(PdfPaintSample {
                        components: s.components.map(|c| c * 255.0),
                        ..s
                    });
                }
                let ax = (nu * FUNCTION_GRID - 0.5).clamp(0.0, FUNCTION_GRID - 1.0);
                let ay = (nv * FUNCTION_GRID - 0.5).clamp(0.0, FUNCTION_GRID - 1.0);
                let (ix0, ix1, tx) = (ax.floor() as u32, ax.ceil() as u32, ax.fract());
                let (iy0, iy1, ty) = (ay.floor() as u32, ay.ceil() as u32, ay.fract());
                let c00 = self.eval_function_texel(*domain, function, ix0, iy0, space)?;
                let c01 = if iy1 == iy0 {
                    c00
                } else {
                    self.eval_function_texel(*domain, function, ix0, iy1, space)?
                };
                let c10 = if ix1 == ix0 {
                    c00
                } else {
                    self.eval_function_texel(*domain, function, ix1, iy0, space)?
                };
                let c11 = if ix1 == ix0 {
                    c01
                } else if iy1 == iy0 {
                    c10
                } else {
                    self.eval_function_texel(*domain, function, ix1, iy1, space)?
                };
                let mut components = [0.0f64; 4];
                for i in 0..4 {
                    let col0 = (1.0 - ty) * c00[i] + ty * c01[i];
                    let col1 = (1.0 - ty) * c10[i] + ty * c11[i];
                    components[i] = (1.0 - tx) * col0 + tx * col1;
                }
                Ok(PdfPaintSample {
                    components,
                    shape: 1.0,
                    opacity: 1.0,
                })
            }
            ShadingKind::Axial {
                axis,
                domain,
                extend,
                function,
            } => {
                let s = axis.parameter(x, y)?;
                if (s >= 0.0 || extend[0])
                    && (s <= 1.0 || extend[1])
                    && let Some(sample) = self.tabled(s, space)
                {
                    return Ok(sample);
                }
                let t = if s < 0.0 {
                    if extend[0] {
                        domain[0]
                    } else {
                        let u = self.uncovered(space);
                        return Ok(PdfPaintSample {
                            components: u.components.map(|c| c * 255.0),
                            ..u
                        });
                    }
                } else if s > 1.0 {
                    if extend[1] {
                        domain[1]
                    } else {
                        let u = self.uncovered(space);
                        return Ok(PdfPaintSample {
                            components: u.components.map(|c| c * 255.0),
                            ..u
                        });
                    }
                } else if domain[0] == domain[1] {
                    domain[0]
                } else {
                    domain[0] + (domain[1] - domain[0]) * s
                };
                // Reuse exact repeated parameter values across scanlines.
                // The cache is local to this shading and bounded even on skewed ramps.
                let key = (t.to_bits(), space);
                if let Some(&sample) = self.axial_cache.get(&key) {
                    return Ok(PdfPaintSample {
                        components: sample.components.map(|c| c * 255.0),
                        ..sample
                    });
                }
                let sample = self.eval_param_1d(function, t, space)?;
                if self.axial_cache.len() < 4096 {
                    self.axial_cache.insert(key, sample);
                }
                Ok(PdfPaintSample {
                    components: sample.components.map(|c| c * 255.0),
                    ..sample
                })
            }
            ShadingKind::Radial {
                cone,
                domain,
                extend,
                function,
            } => {
                let Some(s) = cone.parameter(x, y, *extend) else {
                    let u = self.uncovered(space);
                    return Ok(PdfPaintSample {
                        components: u.components.map(|c| c * 255.0),
                        ..u
                    });
                };
                let s_clamped = s.clamp(0.0, 1.0);
                if let Some(sample) = self.tabled(s_clamped, space) {
                    return Ok(sample);
                }
                let t = if domain[0] == domain[1] {
                    domain[0]
                } else {
                    domain[0] + (domain[1] - domain[0]) * s_clamped
                };
                let sample = self.eval_param_1d(function, t, space)?;
                Ok(PdfPaintSample {
                    components: sample.components.map(|c| c * 255.0),
                    ..sample
                })
            }
            ShadingKind::GouraudMesh { .. } | ShadingKind::PatchMesh { .. } => {
                let Some(grid) = self.mesh else {
                    let bg = self.uncovered(space);
                    return Ok(PdfPaintSample {
                        components: bg.components.map(|c| c * 255.),
                        ..bg
                    });
                };
                let u = (x - grid.origin[0]) / grid.span[0];
                let v = (y - grid.origin[1]) / grid.span[1];
                let tap = self.mesh_tap(grid, u, v, space)?;
                Ok(PdfPaintSample {
                    shape: (tap.alpha / 255.).min(1.),
                    opacity: 1.,
                    components: if tap.alpha > 0. {
                        tap.color.map(|c| (c / tap.alpha).clamp(0., 255.))
                    } else {
                        [0.; 4]
                    },
                })
            }
        }
    }

    fn mesh_tap(&mut self, grid: MeshGrid, u: f64, v: f64, space: u32) -> Result<MeshTap> {
        let mut tap = MeshTap::default();
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            tap.add(self.uncovered(space), 1.);
            return Ok(tap);
        }
        let (ShadingKind::GouraudMesh { function, .. } | ShadingKind::PatchMesh { function, .. }) =
            &self.shading.kind
        else {
            unreachable!()
        };
        let axis = |p: f64, n: f64| {
            let a = (p * n - 0.5).clamp(0., n - 1.);
            let t = a.fract();
            [(a.floor(), 1. - t), (a.ceil(), t)]
        };
        // Native bilinear filters visit the top two texels before the bottom
        // two. Keep premultiplied values until all four subpixels are added.
        for (sy, wy) in axis(v, grid.size[1]) {
            for (sx, wx) in axis(u, grid.size[0]) {
                let weight = wx * wy;
                if weight == 0. {
                    continue;
                }
                if let Some(texture) = &self.texture {
                    let alpha = weight * 255.;
                    tap.alpha += alpha;
                    for (dst, byte) in tap
                        .color
                        .iter_mut()
                        .zip(texture.rgb(sx as usize, sy as usize))
                    {
                        *dst += alpha * f64::from(byte);
                    }
                    continue;
                }
                let (dx, dy) = apply_matrix(
                    self.shading_to_device,
                    grid.origin[0] + ((sx + 0.5) / grid.size[0]) * grid.span[0],
                    grid.origin[1] + ((sy + 0.5) / grid.size[1]) * grid.span[1],
                );
                let mut interp = [0.; 32];
                let sample = match self
                    .accel
                    .as_ref()
                    .and_then(|a| a.sample_device(dx, dy, &mut interp))
                {
                    None => self.uncovered(space),
                    Some(n) => match function {
                        Some(f) => self.eval_param_1d(f, interp[0], space)?,
                        None => self.eval_color_components(&interp[..n], space)?,
                    },
                };
                tap.add(sample, weight);
            }
        }
        Ok(tap)
    }

    /// Evaluate all four quarter-pixel subsamples of device pixel `(px, py)` in
    /// byte-scaled space, apply optional geometric `/BBox` coverage `cov`, and
    /// cache the resulting pixel sample for the remaining three taps.
    fn sample_pixel_coherent(
        &mut self,
        px: f64,
        py: f64,
        inv: [f64; 6],
        space: u32,
        cov: u8,
    ) -> Result<PdfPaintSample> {
        let key = (px as i64, py as i64, space);
        if let Some((cx, cy, cs, cached)) = self.pixel_cache
            && (cx, cy, cs) == key
        {
            return Ok(cached);
        }
        self.budget.check()?;
        let count = if space == GROUP_CMYK { 4 } else { 3 };
        let mut sum_color = [0.0f64; 4];
        let mut sum_alpha = 0.0f64;
        let mut sum_shape = 0.0f64;
        let alpha_scale = if self.mesh.is_some() { 255. } else { 1. };
        for (dx, dy) in QUARTER_TAPS {
            if let Some(grid) = self.mesh {
                let (u, v) = apply_matrix(grid.inverse, px + dx, py + dy);
                let tap = self.mesh_tap(grid, u, v, space)?;
                sum_alpha += tap.alpha;
                sum_shape += tap.alpha;
                for (dst, src) in sum_color.iter_mut().zip(tap.color) {
                    *dst += src;
                }
                continue;
            }
            let (u, v) = apply_matrix(inv, px + dx, py + dy);
            let s = self.sample_unclipped_scaled(u, v, space)?;
            let a = s.shape * s.opacity;
            sum_shape += s.shape;
            sum_alpha += a;
            for (dst, &src) in sum_color[..count].iter_mut().zip(&s.components[..count]) {
                *dst += a * src;
            }
        }
        let avg_shape = (sum_shape * 0.25 / alpha_scale).clamp(0.0, 1.0);
        let avg_alpha = (sum_alpha * 0.25 / alpha_scale).clamp(0.0, 1.0);
        let mut components = [0.0f64; 4];
        if sum_alpha > 0.0 {
            let quantize_rgb = space == GROUP_RGB && !self.dither(inv);
            for (dst, &sum) in components[..count].iter_mut().zip(&sum_color[..count]) {
                let v = (sum / sum_alpha).clamp(0.0, 255.0);
                *dst = if quantize_rgb {
                    ((v + 0.5).floor() / 255.0).clamp(0.0, 1.0)
                } else {
                    (v / 255.0).clamp(0.0, 1.0)
                };
            }
        }
        let clip_f = f64::from(cov) / 255.0;
        let shape = (avg_shape * clip_f).clamp(0.0, 1.0);
        let opacity = if avg_shape > 0.0 {
            (avg_alpha / avg_shape).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let out = PdfPaintSample {
            components,
            shape,
            opacity: if shape > 0.0 { opacity } else { 0.0 },
        };
        self.pixel_cache = Some((key.0, key.1, key.2, out));
        Ok(out)
    }

    fn is_grid_shading(&self) -> bool {
        matches!(
            self.shading.kind,
            ShadingKind::FunctionBased { .. }
                | ShadingKind::GouraudMesh { .. }
                | ShadingKind::PatchMesh { .. }
        )
    }
}

impl PdfPaintSource for ShadingSampler<'_, '_, '_> {
    fn constant_axes(&self, inv: [f64; 6], space: u32) -> [Option<f64>; 2] {
        let ShadingKind::Axial { axis, .. } = self.shading.kind else {
            return [None; 2];
        };
        // Coordinates outside the original scale must be normalized
        // per tap, even for an otherwise perfectly horizontal ramp.
        if self.bbox_clip.is_some()
            || self
                .gradient_table
                .as_ref()
                .is_none_or(|(group, _)| *group != space)
        {
            return [None; 2];
        }
        let [dx, dy] = axis.unit;
        let fixed =
            |a: f64, b: f64| ((dx == 0. || a == 0.) && (dy == 0. || b == 0.)).then_some(axis.scale);
        [fixed(inv[0], inv[1]), fixed(inv[2], inv[3])]
    }

    fn rgb_row_bound(&self, inv: [f64; 6]) -> Option<(f64, f64)> {
        let ShadingKind::Axial {
            axis,
            extend: [true, true],
            ..
        } = &self.shading.kind
        else {
            return None;
        };
        let (group, table) = self.gradient_table.as_ref()?;
        if self.bbox_clip.is_some()
            || *group != GROUP_RGB
            || inv[1] != 0.
            || inv[2] != 0.
            || axis.coords[0].to_bits() != axis.coords[2].to_bits()
            || !(1e-30..=1e30).contains(&axis.scale)
            || axis.length < 0.25
            || !table.iter().all(|p| {
                p.shape.to_bits() == 1f64.to_bits()
                    && p.opacity.to_bits() == 1f64.to_bits()
                    && p.components.iter().all(|v| (0.0..=1.0).contains(v))
            })
        {
            return None;
        }
        // At scales S..2S the normalized endpoints are within [-1, 1],
        // at least 1/8 apart. The x term vanishes. The rounded differences
        // deviate by < 4 eps, and the square root and two divisions keep
        // the projection error below 1e-11 even at the shortest span.
        // Clamping followed by the 512-entry linear table is continuous,
        // with slope <= 511. Allow for errors at both ends and filtering.
        Some((2. * axis.scale, 1e-7))
    }

    fn dither(&self, inv: [f64; 6]) -> bool {
        if let ShadingKind::Axial { axis, .. } = self.shading.kind {
            let [dx, dy] = axis.unit;
            let gx = inv[0] * dx + inv[1] * dy;
            let gy = inv[2] * dx + inv[3] * dy;
            return 255. * gx.hypot(gy) < axis.scale * axis.length;
        }
        false
    }
    fn bounds(&self) -> Option<[f64; 4]> {
        // A pattern background also covers everything outside the geometry.
        if self.use_background && self.shading.background.is_some() {
            return None;
        }
        self.shading.geometry_bounds()
    }

    fn sample(&mut self, x: f64, y: f64, space: u32) -> Result<PdfPaintSample> {
        let mut cov = 255u8;
        let mut quarter_pixel = None;
        if self.bbox_clip.is_some() || self.is_grid_shading() {
            let (dev_x, dev_y) = apply_matrix(self.shading_to_device, x, y);
            quarter_pixel = is_quarter_tap(dev_x, dev_y);
        }

        if let Some(clip) = self.bbox_clip {
            match (quarter_pixel, clip.pixel_coverage(0.0, 0.0)) {
                (_, Some(0)) if matches!(clip, BBoxClip::Empty) => {
                    return Ok(PdfPaintSample {
                        components: [0.0; 4],
                        shape: 0.0,
                        opacity: 0.0,
                    });
                }
                (Some((px, py)), _) => {
                    if let Some(c) = clip.pixel_coverage(px, py) {
                        if c == 0 {
                            return Ok(PdfPaintSample {
                                components: [0.0; 4],
                                shape: 0.0,
                                opacity: 0.0,
                            });
                        }
                        cov = c;
                    } else if let Some(bbox) = self.shading.bbox
                        && (x < bbox[0] || x > bbox[2] || y < bbox[1] || y > bbox[3])
                    {
                        return Ok(PdfPaintSample {
                            components: [0.0; 4],
                            shape: 0.0,
                            opacity: 0.0,
                        });
                    }
                }
                (None, _) => {
                    if let Some(bbox) = self.shading.bbox
                        && (x < bbox[0] || x > bbox[2] || y < bbox[1] || y > bbox[3])
                    {
                        return Ok(PdfPaintSample {
                            components: [0.0; 4],
                            shape: 0.0,
                            opacity: 0.0,
                        });
                    }
                }
            }
        }

        if let (Some((px, py)), Some(inv)) = (quarter_pixel, self.inv_shading_to_device)
            && (cov < 255 || self.is_grid_shading())
        {
            return self.sample_pixel_coherent(px, py, inv, space, cov);
        }

        let s = self.sample_unclipped_scaled(x, y, space)?;
        Ok(PdfPaintSample {
            components: s.components.map(|c| (c / 255.0).clamp(0.0, 1.0)),
            shape: s.shape,
            opacity: s.opacity,
        })
    }
}

/// Keep the original endpoints for bounds and extreme transforms. Normalizing
/// them *before* subtraction also keeps opposite-sign large coordinates finite.
#[derive(Clone, Debug)]
pub(crate) struct RadialCone {
    coords: [f64; 6],
    scale: f64,
    unit: UnitCone,
}

#[derive(Clone, Debug)]
struct UnitCone {
    x: f64,
    y: f64,
    r: f64,
    dx: f64,
    dy: f64,
    dr: f64,
    a: f64,
}

impl RadialCone {
    fn new(coords: [f64; 6]) -> Self {
        let scale = coords.into_iter().map(f64::abs).fold(0., f64::max);
        let unit = UnitCone::new(coords, if scale == 0. { 1. } else { scale });
        Self {
            coords,
            scale,
            unit,
        }
    }

    #[allow(clippy::float_cmp)]
    fn empty(&self) -> bool {
        let [x, y, r, x1, y1, r1] = self.coords;
        (r == 0. && r1 == 0.) || (x == x1 && y == y1 && r == r1)
    }

    fn parameter(&self, x: f64, y: f64, extend: [bool; 2]) -> Option<f64> {
        if self.empty() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        // The cone is shared by all samples within the original coordinate
        // range. For a distant sample keep both it and the endpoints in [-1,1].
        let outside = x.abs().max(y.abs());
        if outside > self.scale {
            UnitCone::new(self.coords, outside).solve(x / outside, y / outside, extend)
        } else {
            self.unit.solve(x / self.scale, y / self.scale, extend)
        }
    }
}

impl UnitCone {
    fn new(coords: [f64; 6], scale: f64) -> Self {
        let [x, y, r, x1, y1, r1] = coords.map(|v| v / scale);
        let (dx, dy, dr) = (x1 - x, y1 - y, r1 - r);
        let a = dx * dx + dy * dy - dr * dr;
        Self {
            x,
            y,
            r,
            dx,
            dy,
            dr,
            a,
        }
    }

    fn solve(&self, x: f64, y: f64, extend: [bool; 2]) -> Option<f64> {
        let (px, py) = (x - self.x, y - self.y);
        let Self {
            r: r0,
            dx,
            dy,
            dr,
            a,
            ..
        } = *self;
        let b = -2.0 * (px * dx + py * dy + r0 * dr);
        let c = px * px + py * py - r0 * r0;

        let mut roots = [0.0f64; 2];
        let n = if a == 0.0 {
            if b != 0.0 {
                roots[0] = -c / b;
                1
            } else if c == 0.0 {
                // At the shared tangent of a cone every circle contains the sample.
                // The last one supplies its colour, including a zero-radius endpoint.
                roots[0] = 1.0;
                1
            } else {
                0
            }
        } else {
            let product = 4.0 * a * c;
            let mut disc = b * b - product;
            if disc < 0.0 && disc >= -8.0 * f64::EPSILON * (b * b + product.abs()) {
                disc = 0.0;
            }
            if disc < 0.0 {
                return None;
            }
            if disc == 0.0 {
                roots[0] = -b / (2.0 * a);
                1
            } else {
                let q = -0.5 * (b + disc.sqrt().copysign(b));
                roots[0] = q / a;
                roots[1] = c / q;
                2
            }
        };

        // ISO 32000-1 8.7.4.5.4: the last admissible circle wins. Reject negative
        // radii (preserving fused rounding) and disabled extensions before selecting.
        let mut best: Option<f64> = None;
        for &s in &roots[..n] {
            if !s.is_finite() || (s < 0.0 && !extend[0]) || (s > 1.0 && !extend[1]) {
                continue;
            }
            if ((s < 0.0 && dr > 0.0) || (s > 1.0 && dr < 0.0)) && s.mul_add(dr, r0) < 0.0 {
                continue;
            }
            if best.is_none_or(|prev| s > prev) {
                best = Some(s);
            }
        }
        best
    }
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

fn parse_shading_type(dict: &Dict<'_>) -> Result<i32> {
    let Some(Object::Number(n)) = dict.get::<Object<'_>>(b"ShadingType") else {
        return Err(Error::format("Invalid or missing ShadingType"));
    };
    let v = n.as_f64();
    if !v.is_finite() || v.fract() != 0.0 || v < f64::from(i32::MIN) || v > f64::from(i32::MAX) {
        return Err(Error::format("Non-integer ShadingType"));
    }
    Ok(v as i32)
}

fn parse_finite_numbers(arr: &Array<'_>) -> Result<Vec<f64>> {
    let mut out = Vec::new();
    for obj in arr.iter::<Object<'_>>() {
        let Object::Number(n) = obj else {
            return Err(Error::format("Non-numeric entry in shading array"));
        };
        let v = n.as_f64();
        if !v.is_finite() {
            return Err(Error::format("Non-finite number in shading array"));
        }
        out.push(v);
    }
    Ok(out)
}

fn parse_optional_bbox(dict: &Dict<'_>) -> Result<Option<[f64; 4]>> {
    match dict.get::<Object<'_>>(b"BBox") {
        None | Some(Object::Null(_)) => Ok(None),
        Some(Object::Array(a)) => {
            let nums = parse_finite_numbers(&a)?;
            if nums.len() != 4 {
                return Err(Error::format("Shading BBox must have 4 numbers"));
            }
            Ok(Some([
                nums[0].min(nums[2]),
                nums[1].min(nums[3]),
                nums[0].max(nums[2]),
                nums[1].max(nums[3]),
            ]))
        }
        Some(_) => Err(Error::format("Invalid shading BBox")),
    }
}

fn parse_domain_1d(dict: &Dict<'_>) -> Result<[f64; 2]> {
    match dict.get::<Object<'_>>(b"Domain") {
        None | Some(Object::Null(_)) => Ok([0.0, 1.0]),
        Some(Object::Array(a)) => {
            let nums = parse_finite_numbers(&a)?;
            if nums.len() != 2 || nums[0] > nums[1] {
                return Err(Error::format("Invalid 1D shading Domain"));
            }
            Ok([nums[0], nums[1]])
        }
        Some(_) => Err(Error::format("Invalid shading Domain")),
    }
}

fn parse_extend(dict: &Dict<'_>) -> Result<[bool; 2]> {
    match dict.get::<Object<'_>>(b"Extend") {
        None | Some(Object::Null(_)) => Ok([false, false]),
        Some(Object::Array(a)) => {
            let mut flags = Vec::new();
            for obj in a.iter::<Object<'_>>() {
                let Object::Boolean(b) = obj else {
                    return Err(Error::format("Non-boolean shading Extend entry"));
                };
                flags.push(b);
            }
            if flags.len() != 2 {
                return Err(Error::format("Shading Extend must have 2 booleans"));
            }
            Ok([flags[0], flags[1]])
        }
        Some(_) => Err(Error::format("Invalid shading Extend")),
    }
}

fn parse_type1(
    dict: &Dict<'_>,
    n_comp: usize,
    control: Option<&Control<'_>>,
) -> Result<ShadingKind> {
    let domain = match dict.get::<Object<'_>>(b"Domain") {
        None | Some(Object::Null(_)) => [0.0, 1.0, 0.0, 1.0],
        Some(Object::Array(a)) => {
            let nums = parse_finite_numbers(&a)?;
            if nums.len() != 4 || nums[0] > nums[1] || nums[2] > nums[3] {
                return Err(Error::format("Invalid Type 1 shading Domain"));
            }
            [nums[0], nums[1], nums[2], nums[3]]
        }
        Some(_) => return Err(Error::format("Invalid Type 1 shading Domain")),
    };
    let matrix = match dict.get::<Object<'_>>(b"Matrix") {
        None | Some(Object::Null(_)) => IDENTITY,
        Some(Object::Array(a)) => {
            let nums = parse_finite_numbers(&a)?;
            if nums.len() != 6 {
                return Err(Error::format("Invalid Type 1 shading Matrix"));
            }
            [nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]]
        }
        Some(_) => return Err(Error::format("Invalid Type 1 shading Matrix")),
    };
    let inv_matrix = inverse_matrix(matrix)?;
    let function = ShadingFunction::parse(dict, 2, n_comp, control)?;
    Ok(ShadingKind::FunctionBased {
        domain,
        inv_matrix,
        function,
    })
}

fn parse_type2(
    dict: &Dict<'_>,
    n_comp: usize,
    control: Option<&Control<'_>>,
) -> Result<ShadingKind> {
    let Some(Object::Array(a)) = dict.get::<Object<'_>>(b"Coords") else {
        return Err(Error::format("Missing axial shading Coords"));
    };
    let nums = parse_finite_numbers(&a)?;
    if nums.len() != 4 {
        return Err(Error::format("Axial shading Coords must have 4 numbers"));
    }
    let axis = AxialProjection::new([nums[0], nums[1], nums[2], nums[3]])?;
    let domain = parse_domain_1d(dict)?;
    let extend = parse_extend(dict)?;
    let function = ShadingFunction::parse(dict, 1, n_comp, control)?;
    Ok(ShadingKind::Axial {
        axis,
        domain,
        extend,
        function,
    })
}

fn parse_type3(
    dict: &Dict<'_>,
    n_comp: usize,
    control: Option<&Control<'_>>,
) -> Result<ShadingKind> {
    let Some(Object::Array(a)) = dict.get::<Object<'_>>(b"Coords") else {
        return Err(Error::format("Missing radial shading Coords"));
    };
    let nums = parse_finite_numbers(&a)?;
    if nums.len() != 6 {
        return Err(Error::format("Radial shading Coords must have 6 numbers"));
    }
    if nums[2] < 0.0 || nums[5] < 0.0 {
        return Err(Error::format("Negative radial shading radius"));
    }
    let domain = parse_domain_1d(dict)?;
    let extend = parse_extend(dict)?;
    let function = ShadingFunction::parse(dict, 1, n_comp, control)?;
    Ok(ShadingKind::Radial {
        cone: RadialCone::new([nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]]),
        domain,
        extend,
        function,
    })
}

// ---------------------------------------------------------------------------
// Mesh bitstream decoding (Types 4, 5, 6, 7)
// ---------------------------------------------------------------------------

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn remaining_bits(&self) -> usize {
        self.data
            .len()
            .saturating_mul(8)
            .saturating_sub(self.bit_pos)
    }

    // Each triangle mesh vertex (Types 4/5), unlike a Type 6/7 patch,
    // starts on a byte boundary, regardless of the component widths.
    fn align_byte(&mut self) {
        self.bit_pos = self.bit_pos.next_multiple_of(8);
    }

    fn read_bits(&mut self, count: u32) -> Option<u32> {
        if count as usize > self.remaining_bits() {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..count {
            let byte = self.data[self.bit_pos / 8];
            let shift = 7 - (self.bit_pos % 8);
            val = (val << 1) | u32::from((byte >> shift) & 1);
            self.bit_pos += 1;
        }
        Some(val)
    }
}

struct MeshFormat {
    bpc_coord: u32,
    bpc_comp: u32,
    bpf: u32,
    x_range: (f64, f64),
    y_range: (f64, f64),
    c_ranges: Vec<(f64, f64)>,
}

impl MeshFormat {
    fn parse(dict: &Dict<'_>, need_flag: bool, n_c: usize) -> Result<Self> {
        let int_field = |key: &[u8]| -> Result<u32> {
            let Some(Object::Number(n)) = dict.get::<Object<'_>>(key) else {
                return Err(Error::format("Missing mesh bit depth"));
            };
            let v = n.as_f64();
            if !v.is_finite() || v.fract() != 0.0 || v < 0.0 || v > 64.0 {
                return Err(Error::format("Invalid mesh bit depth"));
            }
            Ok(v as u32)
        };
        let bpc_coord = int_field(b"BitsPerCoordinate")?;
        if !matches!(bpc_coord, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
            return Err(Error::format("Invalid BitsPerCoordinate"));
        }
        let bpc_comp = int_field(b"BitsPerComponent")?;
        if !matches!(bpc_comp, 1 | 2 | 4 | 8 | 12 | 16) {
            return Err(Error::format("Invalid BitsPerComponent"));
        }
        let bpf = if need_flag {
            let f = int_field(b"BitsPerFlag")?;
            if !matches!(f, 2 | 4 | 8) {
                return Err(Error::format("Invalid BitsPerFlag"));
            }
            f
        } else {
            0
        };
        let Some(Object::Array(decode_arr)) = dict.get::<Object<'_>>(b"Decode") else {
            return Err(Error::format("Missing mesh Decode"));
        };
        let nums = parse_finite_numbers(&decode_arr)?;
        if nums.len() != 4 + 2 * n_c {
            return Err(Error::format("Mesh Decode length mismatch"));
        }
        let mut c_ranges = Vec::with_capacity(n_c);
        for &[lo, hi] in nums[4..].as_chunks::<2>().0 {
            c_ranges.push((lo, hi));
        }
        Ok(Self {
            bpc_coord,
            bpc_comp,
            bpf,
            x_range: (nums[0], nums[1]),
            y_range: (nums[2], nums[3]),
            c_ranges,
        })
    }

    fn decode_unit(raw: u32, bits: u32) -> f64 {
        let denom = if bits == 32 {
            f64::from(u32::MAX)
        } else {
            ((1u64 << bits) - 1) as f64
        };
        f64::from(raw) / denom
    }

    fn read_point(&self, bits: &mut BitReader<'_>) -> Result<[f64; 2]> {
        let rx = bits
            .read_bits(self.bpc_coord)
            .ok_or_else(|| Error::format("Truncated mesh coordinate"))?;
        let ry = bits
            .read_bits(self.bpc_coord)
            .ok_or_else(|| Error::format("Truncated mesh coordinate"))?;
        let x = self.x_range.0
            + Self::decode_unit(rx, self.bpc_coord) * (self.x_range.1 - self.x_range.0);
        let y = self.y_range.0
            + Self::decode_unit(ry, self.bpc_coord) * (self.y_range.1 - self.y_range.0);
        Ok([x, y])
    }

    fn read_color(&self, bits: &mut BitReader<'_>) -> Result<Vec<f64>> {
        let mut out = Vec::with_capacity(self.c_ranges.len());
        for &(lo, hi) in &self.c_ranges {
            let rc = bits
                .read_bits(self.bpc_comp)
                .ok_or_else(|| Error::format("Truncated mesh color component"))?;
            out.push(lo + Self::decode_unit(rc, self.bpc_comp) * (hi - lo));
        }
        Ok(out)
    }

    fn read_vertex(&self, bits: &mut BitReader<'_>) -> Result<MeshVertex> {
        let [x, y] = self.read_point(bits)?;
        let components = self.read_color(bits)?;
        bits.align_byte();
        Ok(MeshVertex { x, y, components })
    }
}

fn decode_mesh_stream(stream: &Stream<'_>) -> Result<Vec<u8>> {
    let data = stream
        .decoded()
        .map_err(|_| Error::format("Failed to decode mesh shading stream"))?;
    if data.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("Mesh shading stream exceeds limit"));
    }
    Ok(data.into_owned())
}

fn parse_type4(
    dict: &Dict<'_>,
    stream: &Stream<'_>,
    n_comp: usize,
    control: Option<&Control<'_>>,
) -> Result<ShadingKind> {
    let function = ShadingFunction::parse_optional(dict, 1, n_comp, control)?;
    let n_c = if function.is_some() { 1 } else { n_comp };
    let fmt = MeshFormat::parse(dict, true, n_c)?;
    let data = decode_mesh_stream(stream)?;
    let mut bits = BitReader::new(&data);
    let mut triangles = Vec::new();
    let mut prev: Option<[MeshVertex; 3]> = None;
    while bits.remaining_bits() != 0 {
        if triangles.len().is_multiple_of(256) {
            check_cancelled(control)?;
        }
        if triangles.len() >= MAX_MESH_PRIMITIVES {
            return Err(Error::limit("Mesh triangle budget exceeded"));
        }
        let flag = bits
            .read_bits(fmt.bpf)
            .ok_or_else(|| Error::format("Truncated Type 4 flag"))?
            & 3;
        match flag {
            0 => {
                let v0 = fmt.read_vertex(&mut bits)?;
                let _f1 = bits
                    .read_bits(fmt.bpf)
                    .ok_or_else(|| Error::format("Truncated Type 4 flag"))?;
                let v1 = fmt.read_vertex(&mut bits)?;
                let _f2 = bits
                    .read_bits(fmt.bpf)
                    .ok_or_else(|| Error::format("Truncated Type 4 flag"))?;
                let v2 = fmt.read_vertex(&mut bits)?;
                let tri = [v0, v1, v2];
                triangles.push(MeshTriangle { v: tri.clone() });
                prev = Some(tri);
            }
            1 => {
                let Some(p) = &prev else {
                    return Err(Error::format("Type 4 flag 1 without prior triangle"));
                };
                let v2 = fmt.read_vertex(&mut bits)?;
                let tri = [p[1].clone(), p[2].clone(), v2];
                triangles.push(MeshTriangle { v: tri.clone() });
                prev = Some(tri);
            }
            2 => {
                let Some(p) = &prev else {
                    return Err(Error::format("Type 4 flag 2 without prior triangle"));
                };
                let v2 = fmt.read_vertex(&mut bits)?;
                let tri = [p[0].clone(), p[2].clone(), v2];
                triangles.push(MeshTriangle { v: tri.clone() });
                prev = Some(tri);
            }
            _ => return Err(Error::format("Invalid Type 4 edge flag")),
        }
    }
    if triangles.is_empty() {
        return Err(Error::format("Empty mesh shading stream"));
    }
    Ok(ShadingKind::GouraudMesh {
        triangles,
        function,
    })
}

fn parse_type5(
    dict: &Dict<'_>,
    stream: &Stream<'_>,
    n_comp: usize,
    control: Option<&Control<'_>>,
) -> Result<ShadingKind> {
    let function = ShadingFunction::parse_optional(dict, 1, n_comp, control)?;
    let n_c = if function.is_some() { 1 } else { n_comp };
    let fmt = MeshFormat::parse(dict, false, n_c)?;
    let vpr = match dict.get::<Object<'_>>(b"VerticesPerRow") {
        Some(Object::Number(n)) => {
            let v = n.as_f64();
            if !v.is_finite() || v.fract() != 0.0 || v < 2.0 || v > 65_536.0 {
                return Err(Error::format("Invalid Type 5 VerticesPerRow"));
            }
            v as usize
        }
        _ => return Err(Error::format("Missing Type 5 VerticesPerRow")),
    };
    let data = decode_mesh_stream(stream)?;
    let mut bits = BitReader::new(&data);
    let vertex_bits = (fmt.bpc_coord as usize) * 2 + (fmt.bpc_comp as usize) * n_c;
    let mut rows: Vec<Vec<MeshVertex>> = Vec::new();
    while bits.remaining_bits() >= vertex_bits.next_multiple_of(8) * vpr {
        check_cancelled(control)?;
        let mut row = Vec::with_capacity(vpr);
        for _ in 0..vpr {
            row.push(fmt.read_vertex(&mut bits)?);
        }
        rows.push(row);
        if rows.len().saturating_mul(vpr) > MAX_MESH_PRIMITIVES * 2 {
            return Err(Error::limit("Lattice mesh vertex budget exceeded"));
        }
    }
    if bits.remaining_bits() != 0 || rows.len() < 2 {
        return Err(Error::format("Invalid mesh shading lattice"));
    }
    let mut triangles = Vec::new();
    for pair in rows.windows(2) {
        let r0 = &pair[0];
        let r1 = &pair[1];
        for i in 0..(vpr - 1) {
            if triangles.len() + 2 > MAX_MESH_PRIMITIVES {
                return Err(Error::limit("Lattice mesh triangle budget exceeded"));
            }
            triangles.push(MeshTriangle {
                v: [r0[i].clone(), r0[i + 1].clone(), r1[i].clone()],
            });
            triangles.push(MeshTriangle {
                v: [r0[i + 1].clone(), r1[i].clone(), r1[i + 1].clone()],
            });
        }
    }
    Ok(ShadingKind::GouraudMesh {
        triangles,
        function,
    })
}

fn parse_type6_or_7(
    dict: &Dict<'_>,
    stream: &Stream<'_>,
    n_comp: usize,
    is_tensor: bool,
    control: Option<&Control<'_>>,
) -> Result<ShadingKind> {
    let function = ShadingFunction::parse_optional(dict, 1, n_comp, control)?;
    let n_c = if function.is_some() { 1 } else { n_comp };
    let fmt = MeshFormat::parse(dict, true, n_c)?;
    let data = decode_mesh_stream(stream)?;
    let mut bits = BitReader::new(&data);
    let mut patches: Vec<TensorPatch> = Vec::new();
    while bits.remaining_bits() >= 8 {
        if patches.len().is_multiple_of(64) {
            check_cancelled(control)?;
        }
        if patches.len() >= MAX_MESH_PRIMITIVES {
            return Err(Error::limit("Patch mesh budget exceeded"));
        }
        let flag = bits
            .read_bits(fmt.bpf)
            .ok_or_else(|| Error::format("Truncated patch flag"))?
            & 3;
        if flag != 0 && patches.is_empty() {
            return Err(Error::format("Non-zero patch flag without prior patch"));
        }
        let patch = if is_tensor {
            read_tensor_patch(&fmt, &mut bits, flag, patches.last())?
        } else {
            read_coons_patch(&fmt, &mut bits, flag, patches.last())?
        };
        patches.push(patch);
    }
    Ok(ShadingKind::PatchMesh { patches, function })
}

/// Convert 12 Coons boundary points (in ISO 32000-1 Table 82 order p0..p11)
/// into a 4x4 tensor-product patch `p[v][u]`.
fn coons_to_tensor(pts: &[[f64; 2]; 12], c: [Vec<f64>; 4]) -> TensorPatch {
    // Boundary mapping:
    // p00 = pts[0], p01 = pts[1], p02 = pts[2], p03 = pts[3]  (u=0, v=0..1)
    // p13 = pts[4], p23 = pts[5], p33 = pts[6]                (v=1, u=0..1)
    // p32 = pts[7], p31 = pts[8], p30 = pts[9]                (u=1, v=1..0)
    // p20 = pts[10], p10 = pts[11]                            (v=0, u=1..0)
    let mut p = [[[0.0; 2]; 4]; 4];
    // Column u=0 (v=0..3)
    p[0][0] = pts[0];
    p[1][0] = pts[1];
    p[2][0] = pts[2];
    p[3][0] = pts[3];
    // Row v=3 (u=1..3)
    p[3][1] = pts[4];
    p[3][2] = pts[5];
    p[3][3] = pts[6];
    // Column u=3 (v=2..0)
    p[2][3] = pts[7];
    p[1][3] = pts[8];
    p[0][3] = pts[9];
    // Row v=0 (u=2..1)
    p[0][2] = pts[10];
    p[0][1] = pts[11];

    // ISO 32000-1 Section 8.7.4.5.7 interior control point formulas:
    let interior = |a: [f64; 2],
                    b: [f64; 2],
                    c1: [f64; 2],
                    c2: [f64; 2],
                    d1: [f64; 2],
                    d2: [f64; 2],
                    e: [f64; 2],
                    f: [f64; 2]|
     -> [f64; 2] {
        [
            (-4.0 * a[0] + 6.0 * (b[0] + c1[0]) - 2.0 * (c2[0] + d1[0]) + 3.0 * (d2[0] + e[0])
                - f[0])
                / 9.0,
            (-4.0 * a[1] + 6.0 * (b[1] + c1[1]) - 2.0 * (c2[1] + d1[1]) + 3.0 * (d2[1] + e[1])
                - f[1])
                / 9.0,
        ]
    };
    // p11 (u=1, v=1)
    p[1][1] = interior(
        p[0][0], p[0][1], p[1][0], p[0][3], p[3][0], p[3][1], p[1][3], p[3][3],
    );
    // p12 (u=1, v=2)
    p[2][1] = interior(
        p[3][0], p[2][0], p[3][1], p[0][0], p[3][3], p[2][3], p[0][1], p[0][3],
    );
    // p22 (u=2, v=2)
    p[2][2] = interior(
        p[3][3], p[3][2], p[2][3], p[3][0], p[0][3], p[0][2], p[2][0], p[0][0],
    );
    // p21 (u=2, v=1)
    p[1][2] = interior(
        p[0][3], p[1][3], p[0][2], p[3][3], p[0][0], p[1][0], p[3][2], p[3][0],
    );
    TensorPatch { p, c }
}

fn read_coons_patch(
    fmt: &MeshFormat,
    bits: &mut BitReader<'_>,
    flag: u32,
    prev: Option<&TensorPatch>,
) -> Result<TensorPatch> {
    let mut pts = [[0.0; 2]; 12];
    let c = if flag == 0 {
        for slot in &mut pts {
            *slot = fmt.read_point(bits)?;
        }
        let c0 = fmt.read_color(bits)?;
        let c1 = fmt.read_color(bits)?;
        let c2 = fmt.read_color(bits)?;
        let c3 = fmt.read_color(bits)?;
        [c0, c1, c2, c3]
    } else {
        let prev = prev.unwrap();
        let (e0, e1, e2, e3, pc0, pc1) = match flag {
            1 => (
                prev.p[3][0],
                prev.p[3][1],
                prev.p[3][2],
                prev.p[3][3],
                prev.c[1].clone(),
                prev.c[2].clone(),
            ),
            2 => (
                prev.p[3][3],
                prev.p[2][3],
                prev.p[1][3],
                prev.p[0][3],
                prev.c[2].clone(),
                prev.c[3].clone(),
            ),
            3 => (
                prev.p[0][3],
                prev.p[0][2],
                prev.p[0][1],
                prev.p[0][0],
                prev.c[3].clone(),
                prev.c[0].clone(),
            ),
            _ => unreachable!(),
        };
        pts[0] = e0;
        pts[1] = e1;
        pts[2] = e2;
        pts[3] = e3;
        for slot in &mut pts[4..12] {
            *slot = fmt.read_point(bits)?;
        }
        let c2 = fmt.read_color(bits)?;
        let c3 = fmt.read_color(bits)?;
        [pc0, pc1, c2, c3]
    };
    Ok(coons_to_tensor(&pts, c))
}

fn read_tensor_patch(
    fmt: &MeshFormat,
    bits: &mut BitReader<'_>,
    flag: u32,
    prev: Option<&TensorPatch>,
) -> Result<TensorPatch> {
    let mut pts = [[0.0; 2]; 16];
    let c = if flag == 0 {
        for slot in &mut pts {
            *slot = fmt.read_point(bits)?;
        }
        let c0 = fmt.read_color(bits)?;
        let c1 = fmt.read_color(bits)?;
        let c2 = fmt.read_color(bits)?;
        let c3 = fmt.read_color(bits)?;
        [c0, c1, c2, c3]
    } else {
        let prev = prev.unwrap();
        let (e0, e1, e2, e3, pc0, pc1) = match flag {
            1 => (
                prev.p[3][0],
                prev.p[3][1],
                prev.p[3][2],
                prev.p[3][3],
                prev.c[1].clone(),
                prev.c[2].clone(),
            ),
            2 => (
                prev.p[3][3],
                prev.p[2][3],
                prev.p[1][3],
                prev.p[0][3],
                prev.c[2].clone(),
                prev.c[3].clone(),
            ),
            3 => (
                prev.p[0][3],
                prev.p[0][2],
                prev.p[0][1],
                prev.p[0][0],
                prev.c[3].clone(),
                prev.c[0].clone(),
            ),
            _ => unreachable!(),
        };
        pts[0] = e0;
        pts[1] = e1;
        pts[2] = e2;
        pts[3] = e3;
        for slot in &mut pts[4..16] {
            *slot = fmt.read_point(bits)?;
        }
        let c2 = fmt.read_color(bits)?;
        let c3 = fmt.read_color(bits)?;
        [pc0, pc1, c2, c3]
    };
    // ISO 32000-1 Table 83 order:
    // 0..11 = boundary (same as Coons), 12 = p11, 13 = p12, 14 = p22, 15 = p21
    // (where index 1st is u, 2nd is v -> our storage is p[v][u]).
    let mut p = [[[0.0; 2]; 4]; 4];
    p[0][0] = pts[0];
    p[1][0] = pts[1];
    p[2][0] = pts[2];
    p[3][0] = pts[3];
    p[3][1] = pts[4];
    p[3][2] = pts[5];
    p[3][3] = pts[6];
    p[2][3] = pts[7];
    p[1][3] = pts[8];
    p[0][3] = pts[9];
    p[0][2] = pts[10];
    p[0][1] = pts[11];
    // Interior points in ISO 32000-1 Table 83:
    // pts[12] = p11 (u=1/3, v=1/3), pts[13] = p12 (u=1/3, v=2/3),
    // pts[14] = p22 (u=2/3, v=2/3), pts[15] = p21 (u=2/3, v=1/3).
    p[1][1] = pts[12];
    p[2][1] = pts[13];
    p[2][2] = pts[14];
    p[1][2] = pts[15];
    Ok(TensorPatch { p, c })
}

// ---------------------------------------------------------------------------
// Device-space tessellation & spatial grid acceleration for Mesh Shadings
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct DevTri {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    inv_area: f64,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
    c0: Vec<f64>,
    c1: Vec<f64>,
    c2: Vec<f64>,
}

impl DevTri {
    fn new(
        p0: [f64; 2],
        p1: [f64; 2],
        p2: [f64; 2],
        c0: Vec<f64>,
        c1: Vec<f64>,
        c2: Vec<f64>,
    ) -> Option<Self> {
        let area = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p2[0] - p0[0]) * (p1[1] - p0[1]);
        if !area.is_finite() || area.abs() < 1e-12 {
            return None;
        }
        Some(Self {
            x0: p0[0],
            y0: p0[1],
            x1: p1[0],
            y1: p1[1],
            x2: p2[0],
            y2: p2[1],
            inv_area: 1.0 / area,
            min_x: p0[0].min(p1[0]).min(p2[0]),
            max_x: p0[0].max(p1[0]).max(p2[0]),
            min_y: p0[1].min(p1[1]).min(p2[1]),
            max_y: p0[1].max(p1[1]).max(p2[1]),
            c0,
            c1,
            c2,
        })
    }

    #[inline]
    fn eval(&self, x: f64, y: f64, out: &mut [f64]) -> Option<usize> {
        // Include boundary slightly so shared edges between adjacent triangles have no seams.
        const EPS: f64 = -1e-7;
        if x < self.min_x - 1e-9
            || x > self.max_x + 1e-9
            || y < self.min_y - 1e-9
            || y > self.max_y + 1e-9
        {
            return None;
        }
        let w0 = ((self.x1 - x) * (self.y2 - y) - (self.x2 - x) * (self.y1 - y)) * self.inv_area;
        let w1 = ((self.x2 - x) * (self.y0 - y) - (self.x0 - x) * (self.y2 - y)) * self.inv_area;
        let w2 = 1.0 - w0 - w1;
        if w0 >= EPS && w1 >= EPS && w2 >= EPS {
            let n = self.c0.len();
            let a = w0.max(0.0);
            let b = w1.max(0.0);
            let c = w2.max(0.0);
            let sum = (a + b + c).max(1e-12);
            let (wa, wb, wc) = (a / sum, b / sum, c / sum);
            let corners = self.c0.iter().zip(&self.c1).zip(&self.c2);
            for (value, ((c0, c1), c2)) in out.iter_mut().zip(corners) {
                *value = wa * c0 + wb * c1 + wc * c2;
            }
            Some(n)
        } else {
            None
        }
    }
}

struct MeshAccel {
    tris: Vec<DevTri>,
    min_x: f64,
    min_y: f64,
    cell_w: f64,
    cell_h: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl MeshAccel {
    fn from_triangles(
        triangles: &[MeshTriangle],
        m: [f64; 6],
        budget: &mut EvalBudget<'_>,
    ) -> Result<Self> {
        let mut tris = Vec::with_capacity(triangles.len());
        for t in triangles {
            budget.check()?;
            let p0 = apply_matrix(m, t.v[0].x, t.v[0].y);
            let p1 = apply_matrix(m, t.v[1].x, t.v[1].y);
            let p2 = apply_matrix(m, t.v[2].x, t.v[2].y);
            if let Some(dt) = DevTri::new(
                [p0.0, p0.1],
                [p1.0, p1.1],
                [p2.0, p2.1],
                t.v[0].components.clone(),
                t.v[1].components.clone(),
                t.v[2].components.clone(),
            ) {
                tris.push(dt);
            }
        }
        Self::build(tris, budget)
    }

    fn from_patches(
        patches: &[TensorPatch],
        m: [f64; 6],
        budget: &mut EvalBudget<'_>,
    ) -> Result<Self> {
        let mut tris = Vec::new();
        for patch in patches {
            budget.check()?;
            let dev = patch
                .p
                .map(|row| row.map(|[x, y]| <[f64; 2]>::from(apply_matrix(m, x, y))));
            subdivide_patch(&dev, &patch.c, 0, &mut tris, budget)?;
        }
        Self::build(tris, budget)
    }

    fn build(tris: Vec<DevTri>, budget: &EvalBudget<'_>) -> Result<Self> {
        if tris.is_empty() {
            return Ok(Self {
                tris,
                min_x: 0.0,
                min_y: 0.0,
                cell_w: 1.0,
                cell_h: 1.0,
                cols: 0,
                rows: 0,
                cells: Vec::new(),
            });
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for t in &tris {
            min_x = min_x.min(t.min_x);
            min_y = min_y.min(t.min_y);
            max_x = max_x.max(t.max_x);
            max_y = max_y.max(t.max_y);
        }
        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        // A triangle can span the entire grid. Without a bound, 524,288
        // overlapping triangles could allocate over two billion cell entries.
        // Measure before allocating. A coarser index keeps the same geometry
        // and reverse painter order, including where the triangles overlap.
        let limit = (tris.len() * 8).max(65_536);
        let mut side = (tris.len() as f64).sqrt().ceil().clamp(1.0, 64.0) as usize;
        'grid: loop {
            let cell_w = span_x / side as f64;
            let cell_h = span_y / side as f64;
            let cell = |offset: f64, size: f64| ((offset / size) as usize).min(side - 1);
            let bounds = |t: &DevTri| {
                (
                    cell(t.min_x - min_x, cell_w),
                    cell(t.max_x - min_x, cell_w),
                    cell(t.min_y - min_y, cell_h),
                    cell(t.max_y - min_y, cell_h),
                )
            };
            let mut references = 0;
            for (idx, t) in tris.iter().enumerate() {
                if idx.is_multiple_of(1024) {
                    budget.check()?;
                }
                let (x0, x1, y0, y1) = bounds(t);
                references += (x1 + 1 - x0) * (y1 + 1 - y0);
                if references > limit {
                    side /= 2;
                    continue 'grid;
                }
            }
            let mut cells = vec![Vec::new(); side * side];
            for (idx, t) in tris.iter().enumerate() {
                if idx.is_multiple_of(256) {
                    budget.check()?;
                }
                let (x0, x1, y0, y1) = bounds(t);
                for cy in y0..=y1 {
                    for cx in x0..=x1 {
                        cells[cy * side + cx].push(idx as u32);
                    }
                }
            }
            return Ok(Self {
                tris,
                min_x,
                min_y,
                cell_w,
                cell_h,
                cols: side,
                rows: side,
                cells,
            });
        }
    }

    fn sample_device(&self, x: f64, y: f64, out: &mut [f64]) -> Option<usize> {
        if self.cols == 0 || self.rows == 0 {
            return None;
        }
        let cx = (x - self.min_x) / self.cell_w;
        let cy = (y - self.min_y) / self.cell_h;
        if !(0.0..self.cols as f64).contains(&cx) || !(0.0..self.rows as f64).contains(&cy) {
            return None;
        }
        let list = &self.cells[cy as usize * self.cols + cx as usize];
        // Reverse order implements ISO 32000 painter's order (later patches/triangles on top).
        for &idx in list.iter().rev() {
            if let Some(n) = self.tris[idx as usize].eval(x, y, out) {
                return Some(n);
            }
        }
        None
    }
}

fn lerp2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [f64::midpoint(a[0], b[0]), f64::midpoint(a[1], b[1])]
}

fn lerp_vec(a: &[f64], b: &[f64]) -> Vec<f64> {
    a.iter()
        .zip(b)
        .map(|(&x, &y)| f64::midpoint(x, y))
        .collect()
}

fn split_cubic(c: [[f64; 2]; 4]) -> ([[f64; 2]; 4], [[f64; 2]; 4]) {
    let m01 = lerp2(c[0], c[1]);
    let m12 = lerp2(c[1], c[2]);
    let m23 = lerp2(c[2], c[3]);
    let m012 = lerp2(m01, m12);
    let m123 = lerp2(m12, m23);
    let mid = lerp2(m012, m123);
    ([c[0], m01, m012, mid], [mid, m123, m23, c[3]])
}

fn patch_deviation_u(p: &[[[f64; 2]; 4]; 4]) -> f64 {
    let mut max_d = 0.0f64;
    for row in p {
        let p0 = row[0];
        let p3 = row[3];
        for (k, &pk) in row.iter().enumerate().take(3).skip(1) {
            let t = k as f64 / 3.0;
            let ex = p0[0] + t * (p3[0] - p0[0]);
            let ey = p0[1] + t * (p3[1] - p0[1]);
            let d = (pk[0] - ex).hypot(pk[1] - ey);
            if d > max_d {
                max_d = d;
            }
        }
    }
    max_d
}

fn patch_deviation_v(p: &[[[f64; 2]; 4]; 4]) -> f64 {
    let mut max_d = 0.0f64;
    for col in 0..4 {
        let p0 = p[0][col];
        let p3 = p[3][col];
        for (k, row) in p.iter().enumerate().take(3).skip(1) {
            let t = k as f64 / 3.0;
            let ex = p0[0] + t * (p3[0] - p0[0]);
            let ey = p0[1] + t * (p3[1] - p0[1]);
            let d = (row[col][0] - ex).hypot(row[col][1] - ey);
            if d > max_d {
                max_d = d;
            }
        }
    }
    max_d
}

fn patch_diag_size(p: &[[[f64; 2]; 4]; 4]) -> f64 {
    let d1 = (p[3][3][0] - p[0][0][0]).hypot(p[3][3][1] - p[0][0][1]);
    let d2 = (p[3][0][0] - p[0][3][0]).hypot(p[3][0][1] - p[0][3][1]);
    d1.max(d2)
}

fn subdivide_patch(
    p: &[[[f64; 2]; 4]; 4],
    c: &[Vec<f64>; 4],
    depth: u32,
    tris: &mut Vec<DevTri>,
    budget: &mut EvalBudget<'_>,
) -> Result<()> {
    budget.check()?;
    if tris.len() >= MAX_MESH_TRIANGLES {
        return Err(Error::limit("Patch tessellation triangle budget exceeded"));
    }
    let du = patch_deviation_u(p);
    let dv = patch_deviation_v(p);
    let diag = patch_diag_size(p);
    // Subdivide when curved beyond 0.0001 device pixels, or when the bilinear quad
    // is still large enough that diagonal color interpolation differs from bilinear
    // interpolation (critical for smooth planar patches & stitching functions).
    let color_varies = c[0] != c[1] || c[1] != c[2] || c[2] != c[3];
    let color_split = color_varies && diag > 1.5 && depth < MAX_PATCH_SUBDIV_DEPTH;
    let curve_split = (du > 0.0001 || dv > 0.0001) && depth < MAX_PATCH_SUBDIV_DEPTH;
    if !curve_split && !color_split {
        // Emit two triangles from the 4 corners:
        // c[0] = (u=0,v=0) = p[0][0]
        // c[1] = (u=0,v=1) = p[3][0]
        // c[2] = (u=1,v=1) = p[3][3]
        // c[3] = (u=1,v=0) = p[0][3]
        if let Some(t1) = DevTri::new(
            p[0][0],
            p[3][0],
            p[0][3],
            c[0].clone(),
            c[1].clone(),
            c[3].clone(),
        ) {
            tris.push(t1);
        }
        if let Some(t2) = DevTri::new(
            p[3][0],
            p[3][3],
            p[0][3],
            c[1].clone(),
            c[2].clone(),
            c[3].clone(),
        ) {
            tris.push(t2);
        }
        return Ok(());
    }
    // Alternate u and v to retain a regular parameter grid for stitching functions.
    let split_u = depth.is_multiple_of(2);
    if split_u {
        let mut left = [[[0.0; 2]; 4]; 4];
        let mut right = [[[0.0; 2]; 4]; 4];
        for r in 0..4 {
            let (l, ri) = split_cubic(p[r]);
            left[r] = l;
            right[r] = ri;
        }
        let c_bot = lerp_vec(&c[0], &c[3]);
        let c_top = lerp_vec(&c[1], &c[2]);
        let c_left = [c[0].clone(), c[1].clone(), c_top.clone(), c_bot.clone()];
        let c_right = [c_bot, c_top, c[2].clone(), c[3].clone()];
        subdivide_patch(&left, &c_left, depth + 1, tris, budget)?;
        subdivide_patch(&right, &c_right, depth + 1, tris, budget)?;
    } else {
        let mut bot = [[[0.0; 2]; 4]; 4];
        let mut top = [[[0.0; 2]; 4]; 4];
        for col in 0..4 {
            let curve = [p[0][col], p[1][col], p[2][col], p[3][col]];
            let (b, t) = split_cubic(curve);
            for r in 0..4 {
                bot[r][col] = b[r];
                top[r][col] = t[r];
            }
        }
        let c_left = lerp_vec(&c[0], &c[1]);
        let c_right = lerp_vec(&c[3], &c[2]);
        let c_bot = [c[0].clone(), c_left.clone(), c_right.clone(), c[3].clone()];
        let c_top = [c_left, c[1].clone(), c[2].clone(), c_right];
        subdivide_patch(&bot, &c_bot, depth + 1, tris, budget)?;
        subdivide_patch(&top, &c_top, depth + 1, tris, budget)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axial_half_byte_ties_change_only_outside_the_original_projection() {
        use crate::{PdfDocument, PdfOpenOptions};
        use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
        use lopdf::{Document, Stream, dictionary};

        // A small vertical ramp crosses a one-byte step at y=1.5.
        // The two rows of taps average to exactly half a byte in real
        // arithmetic. Outside ±3.9 the reference renormalizes each tap.
        let mut doc = Document::with_version("1.7");
        let tree = doc.new_object_id();
        let table = doc.add_object(Stream::new(
            dictionary! {
                "FunctionType"=>0, "Size"=>vec![512.into()], "BitsPerSample"=>8,
                "Domain"=>vec![0.into(), 1.into()],
                "Range"=>vec![0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into()],
            },
            (0..512)
                .flat_map(|i| [if i < 320 { 50 } else { 49 }, 0, 0])
                .collect(),
        ));
        let shade = doc.add_object(dictionary! {
            "ShadingType"=>2, "ColorSpace"=>"DeviceRGB", "Function"=>table,
            "Coords"=>vec![0.into(), 3.9.into(), 0.into(), 0.1.into()],
            "Extend"=>vec![true.into(), true.into()],
        });
        let contents = doc.add_object(Stream::new(
            dictionary! {},
            b"q 1 0 0 -1 0 3 cm /S sh Q".to_vec(),
        ));
        let page = doc.add_object(dictionary! {
            "Type"=>"Page", "Parent"=>tree, "MediaBox"=>vec![0.into(), 0.into(), 12.into(), 3.into()],
            "Resources"=>dictionary!{"Shading"=>dictionary!{"S"=>shade}}, "Contents"=>contents,
        });
        doc.objects.insert(
            tree,
            dictionary! {"Type"=>"Pages", "Kids"=>vec![page.into()], "Count"=>1}.into(),
        );
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
        doc.trailer.set("Root", root);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let pdf = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
        let opts = RenderOptions::default();
        let page = pdf.render(0, 1., &opts, None).unwrap();
        let expected = [50, 50, 50, 50, 49, 50, 49, 49, 50, 49, 49, 49];
        for (x, red) in expected.into_iter().enumerate() {
            assert_eq!(page.pixel_rgba(x as u32, 1), Some([red, 0, 0, 255]));
        }
        let tile = TileRect {
            x: 2,
            y: 0,
            width: 8,
            height: 3,
        };
        let part = pdf.render_tile(0, 1., tile, &opts, None).unwrap();
        for x in 0..tile.width {
            assert_eq!(part.pixel_rgba(x, 1), page.pixel_rgba(x + tile.x, 1));
        }
    }

    #[test]
    fn overlapping_triangles_bound_grid_memory_and_preserve_paint_order() {
        let triangle = |value| {
            DevTri::new(
                [0., 0.],
                [64., 0.],
                [0., 64.],
                vec![value],
                vec![value],
                vec![value],
            )
            .unwrap()
        };
        let mut tris = vec![triangle(0.25); 4095];
        tris.push(triangle(0.75));
        let grid = MeshAccel::build(tris, &EvalBudget::new(None)).unwrap();
        assert!(grid.cells.iter().map(Vec::len).sum::<usize>() <= 65_536);
        let mut color = [0.];
        for (x, y) in [(1., 1.), (16., 32.), (48., 16.)] {
            assert_eq!(grid.sample_device(x, y, &mut color), Some(1));
            assert_eq!(color, [0.75]);
        }
        assert_eq!(grid.sample_device(48., 48., &mut color), None);
    }

    #[test]
    fn radial_common_tangent_selects_last_circle() {
        let cone = RadialCone::new([0., 0., 0., 4., 0., 4.]);
        let no_extend = [false; 2];
        assert_eq!(cone.parameter(0., 0., no_extend), Some(1.));
        assert_eq!(cone.parameter(0.5, 0., no_extend), Some(0.0625));
        assert_eq!(cone.parameter(0., 0.5, no_extend), None);
        for coords in [[20., 20., 4., 20., 20., 4.], [4., 8., 0., 20., 8., 0.]] {
            assert_eq!(RadialCone::new(coords).parameter(12., 8., [true; 2]), None);
        }
    }

    #[test]
    fn radial_rejects_samples_beyond_the_cone() {
        let cone = RadialCone::new([10., 16., 1., 20., 16., 2.]);
        // A small negative discriminant beyond rounding error is a miss.
        assert_eq!(cone.parameter(10., 17.005_037_825, [true; 2]), None);
        // The extension stops at the tip, where the radius reaches zero.
        assert_eq!(cone.parameter(-1e-9, 16., [true, false]), None);
    }

    #[test]
    fn radial_preserves_small_roots_and_large_coordinates() {
        // The minus root is outside the domain, and the plus root is close
        // to zero. Subtracting two nearly equal numbers loses that root.
        let tiny = RadialCone::new([0., 0., 1., 2., 0., 1.]);
        let x = -1. + 1e-10;
        let t = tiny.parameter(x, 0., [false; 2]).unwrap();
        assert!((t - f64::midpoint(1., x)).abs() < 1e-18);
        let large = RadialCone::new([-1e308, 0., 1e307, 1e308, 0., 1e307]);
        let t = large.parameter(0., 0., [false; 2]).unwrap();
        assert!((t - 0.55).abs() < 1e-14);
        // Two roots survive: the larger one is beyond the end circle.
        let near = RadialCone::new([0., 0., 1., 1., 0., 2. - 1e-13]);
        assert!(near.parameter(0.5, 0., [true; 2]).unwrap() > 1e12);
    }

    #[test]
    fn coons_planar_matches_regular_tensor_interior() {
        let pts = [
            [0.0, 0.0],
            [0.0, 1.0 / 3.0],
            [0.0, 2.0 / 3.0],
            [0.0, 1.0],
            [1.0 / 3.0, 1.0],
            [2.0 / 3.0, 1.0],
            [1.0, 1.0],
            [1.0, 2.0 / 3.0],
            [1.0, 1.0 / 3.0],
            [1.0, 0.0],
            [2.0 / 3.0, 0.0],
            [1.0 / 3.0, 0.0],
        ];
        let c = [vec![1.0], vec![0.0], vec![1.0], vec![0.0]];
        let patch = coons_to_tensor(&pts, c);
        assert!((patch.p[1][1][0] - 1.0 / 3.0).abs() < 1e-9);
        assert!((patch.p[1][1][1] - 1.0 / 3.0).abs() < 1e-9);
        assert!((patch.p[2][2][0] - 2.0 / 3.0).abs() < 1e-9);
        assert!((patch.p[2][2][1] - 2.0 / 3.0).abs() < 1e-9);
    }
}
