// SPDX-License-Identifier: MIT

//! Exact area coverage of glyph outlines. Points stay on the 26.6 grid of the
//! scaler, and slopes, curve segments and synthetic weights round like the
//! smooth rasterizer of FreeType (FreeType License), which paints the text of
//! the C engine.

use exreader_core::error::{Error, Result, Status};
use skrifa::raw::{
    model::glyph::outline::{OutlineGlyph, UnscaledOutlineSink},
    tables::glyf::{Glyph, PointFlags, SimpleGlyphFlags},
};
use skrifa::{DrawMemory, Font, GlyphId, PathSink};
use std::ops::Range;
use swash::zeno::{Placement, Point, Verb};

const BITS: u32 = 8;
const UNIT: i64 = 1 << BITS;
/// Subpixels per axis which average overlapping contours.
const OVERSAMPLING: i64 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    On,
    Conic,
    Cubic,
}

impl From<PointFlags> for Kind {
    fn from(flags: PointFlags) -> Self {
        if flags.is_on_curve() {
            Self::On
        } else if flags.is_off_curve_quad() {
            Self::Conic
        } else {
            Self::Cubic
        }
    }
}

type Vector = [i64; 2];

#[derive(Clone, Copy)]
struct Node {
    at: Vector,
    kind: Kind,
}

impl Node {
    fn is_midpoint(self, before: Self, after: Self) -> bool {
        // The path builder divides signed 26.6 sums toward zero.
        self.kind == Kind::On
            && before.kind == Kind::Conic
            && after.kind == Kind::Conic
            && self.at[0] == before.at[0].midpoint(after.at[0])
            && self.at[1] == before.at[1].midpoint(after.at[1])
    }
}

/// Grid fitting can move an explicit on-curve point onto the midpoint of
/// two controls. The path alone then cannot distinguish it from an implied
/// point. Reuse two flat buffers across glyphs painted on the same page.
#[derive(Default)]
pub(super) struct Tags {
    kinds: Vec<Kind>,
    offsets: Vec<usize>,
}

impl Tags {
    fn read(&mut self, font: &Font, glyph: GlyphId) -> Option<()> {
        self.kinds.clear();
        self.offsets.clear();
        let outline = font.outline_glyphs().get(glyph)?;
        let OutlineGlyph::Glyf(glyf) = &outline else {
            return None;
        };
        self.offsets.push(0);
        match glyf.plan().glyph_data.as_ref()? {
            Glyph::Simple(simple) => {
                self.offsets.extend(
                    simple
                        .end_pts_of_contours()
                        .iter()
                        .map(|end| usize::from(end.get()) + 1),
                );
                self.simple_flags(simple.glyph_data(), simple.num_points())?;
            }
            Glyph::Composite(_) => {
                // Keep the library's traversal order and recursion limits.
                outline.draw_unscaled(DrawMemory::Scratch, self).ok()?;
            }
        }
        Some(())
    }

    // Simple glyphs store all flags before the coordinates. Read only
    // those runs, even when the glyph also has variation deltas.
    fn simple_flags(&mut self, data: &[u8], count: usize) -> Option<()> {
        let mut bytes = data.iter().copied();
        self.kinds.reserve(count);
        while self.kinds.len() < count {
            let bits = bytes.next()?;
            let kind = Kind::from(PointFlags::from_bits(bits));
            if SimpleGlyphFlags::from_bits_truncate(bits).contains(SimpleGlyphFlags::REPEAT_FLAG) {
                let end = self.kinds.len() + 1 + usize::from(bytes.next()?);
                if end > count {
                    return None;
                }
                self.kinds.resize(end, kind);
            } else {
                self.kinds.push(kind);
            }
        }
        Some(())
    }

    fn needed(contour: &[Node], transformed: bool) -> bool {
        // Without a transform, moving the origin to the bitmap corner
        // changes rounding only for negative odd sums of two controls.
        contour.iter().enumerate().any(|(i, &node)| {
            if node.kind != Kind::On || (!transformed && node.at[0] > 0 && node.at[1] > 0) {
                return false;
            }
            let before = contour[if i == 0 { contour.len() - 1 } else { i - 1 }];
            let after = contour.get(i + 1).copied().unwrap_or(contour[0]);
            node.is_midpoint(before, after)
                && (transformed
                    || before.at[0].saturating_add(after.at[0]) % 2 == -1
                    || before.at[1].saturating_add(after.at[1]) % 2 == -1)
        })
    }

    fn aligned(&mut self, index: usize, contour: &[Node]) -> Option<&[Kind]> {
        let start = *self.offsets.get(index)?;
        let end = *self.offsets.get(index + 1)?;
        let tags = self.kinds.get_mut(start..end)?;
        // The path starts at the final point if the first is a control.
        if *tags.first()? != Kind::On && tags.last() == Some(&Kind::On) {
            tags.rotate_right(1);
        }
        // TrueType programs can change point kinds. Only use the source
        // flags when they still account for every non-implied point.
        let mut next = tags.iter().copied().peekable();
        let len = contour.len();
        for (i, &node) in contour.iter().enumerate() {
            if next.next_if_eq(&node.kind).is_none()
                && !node.is_midpoint(contour[(i + len - 1) % len], contour[(i + 1) % len])
            {
                return None;
            }
        }
        next.next().is_none().then_some(tags)
    }
}

impl UnscaledOutlineSink for Tags {
    fn start_contour(&mut self) {}

    fn point(&mut self, _: i32, _: i32, flags: PointFlags) {
        self.kinds.push(flags.into());
    }

    fn end_contour(&mut self) {
        self.offsets.push(self.kinds.len());
    }
}

/// Closed contours in 1/64 pixels. The y axis points up.
#[derive(Default)]
pub(super) struct Outline {
    nodes: Vec<Node>,
    contours: Vec<Range<usize>>,
    start: usize,
    conics: bool,
    negative_control: bool,
    raster: Raster,
}

/// Product of a value and a 16.16 factor, rounded to the nearest integer.
fn mul_fix(a: i64, b: i64) -> i64 {
    let product = a * b;
    (product + 0x8000 + (product >> 63)) >> 16
}

fn mul_div(a: i64, b: i64, c: i64) -> i64 {
    let sign = a.signum() * b.signum() * if c < 0 { -1 } else { 1 };
    let (a, b, c) = (a.abs(), b.abs(), c.abs());
    if c == 0 {
        return sign * 0x7fff_ffff;
    }
    sign * ((a * b + (c >> 1)) / c)
}

/// Normalize a vector to 16.16 and return its former length.
#[allow(clippy::many_single_char_names)]
fn normalize(v: &mut Vector) -> i64 {
    let sign = v.map(|c| if c < 0 { -1 } else { 1 });
    let [mut x, mut y] = v.map(|c| c.unsigned_abs() as u32);
    if x == 0 || y == 0 {
        let length = x.max(y);
        for (c, sign) in v.iter_mut().zip(sign) {
            if *c != 0 {
                *c = sign * 0x10000;
            }
        }
        return i64::from(length);
    }
    let estimate = |x: u32, y: u32| {
        if x > y {
            x.wrapping_add(y >> 1)
        } else {
            y.wrapping_add(x >> 1)
        }
    };
    let mut l = estimate(x, y);
    let mut shift = l.leading_zeros().cast_signed();
    shift -= 15 + i32::from(l >= (0xaaaa_aaaa_u32 >> shift));
    if shift > 0 {
        x <<= shift;
        y <<= shift;
        l = estimate(x, y);
    } else {
        x >>= -shift;
        y >>= -shift;
        l >>= -shift;
    }
    // Newton iterations of the reciprocal length minus one.
    let mut b = 0x10000 - l.cast_signed();
    let (sx, sy) = (x.cast_signed(), y.cast_signed());
    let (mut u, mut w);
    loop {
        u = (sx + (sx.wrapping_mul(b) >> 16)).cast_unsigned();
        w = (sy + (sy.wrapping_mul(b) >> 16)).cast_unsigned();
        let square = u.wrapping_mul(u).wrapping_add(w.wrapping_mul(w));
        let mut z = square.cast_signed().wrapping_neg() / 0x200;
        z = z * ((0x10000 + b) >> 8) / 0x10000;
        b += z;
        if z <= 0 {
            break;
        }
    }
    *v = [sign[0] * i64::from(u), sign[1] * i64::from(w)];
    let rest = u.wrapping_mul(x).wrapping_add(w.wrapping_mul(y));
    let length = (0x10000 + rest.cast_signed() / 0x10000).cast_unsigned();
    i64::from(if shift > 0 {
        (length + (1 << (shift - 1))) >> shift
    } else {
        length << -shift
    })
}

// Collect grid coordinates directly into the reusable outline. The scaler
// already visits the path in contour order.
impl PathSink for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.push(Kind::On, x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.push(Kind::On, x, y);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.push(Kind::Conic, cx, cy);
        self.push(Kind::On, x, y);
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.push(Kind::Cubic, ax, ay);
        self.push(Kind::Cubic, bx, by);
        self.push(Kind::On, x, y);
    }

    fn close(&mut self) {
        let start = self.start;
        let mut end = self.nodes.len();
        self.start = end;
        if start == end {
            return;
        }
        // A path returns to its start, but a contour closes by itself.
        let last = self.nodes[end - 1];
        if end > start + 1 && last.kind == Kind::On && last.at == self.nodes[start].at {
            end -= 1;
        }
        self.contours.push(start..end);
    }
}

impl Outline {
    /// Replace only the path. The page's raster buffers stay on the paint thread.
    pub(super) fn use_path(&mut self, mut path: Self) {
        std::mem::swap(&mut self.raster, &mut path.raster);
        *self = path;
    }

    pub(super) fn clear(&mut self) {
        self.nodes.clear();
        self.contours.clear();
        self.start = 0;
        self.conics = false;
        self.negative_control = false;
    }

    /// Loads TrueType 26.6 points and flags directly without an f32 path
    /// round-trip or midpoint expansion/compaction.
    pub(super) fn load_glyf(
        &mut self,
        points: &[skrifa::raw::types::Point<skrifa::raw::types::F26Dot6>],
        flags: &[PointFlags],
        contours: &[u16],
    ) -> bool {
        self.clear();
        if flags.len() != points.len()
            || contours.last().map_or(0, |&end| usize::from(end) + 1) != points.len()
            || contours.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return false;
        }
        self.nodes.reserve(points.len());
        self.contours.reserve(contours.len());
        let mut base = 0usize;
        for &end in contours {
            let end = usize::from(end);
            let start = self.nodes.len();
            for (pt, &flag) in points[base..=end].iter().zip(&flags[base..=end]) {
                let kind = Kind::from(flag);
                let x = i64::from(pt.x.to_bits());
                let y = i64::from(pt.y.to_bits());
                if kind == Kind::Conic {
                    self.conics = true;
                    self.negative_control |= x < 0 || y < 0;
                }
                self.nodes.push(Node { at: [x, y], kind });
            }
            self.contours.push(start..self.nodes.len());
            base = end + 1;
        }
        self.start = self.nodes.len();
        true
    }

    /// Compares finalized contour geometry node-by-node in 26.6 coordinates.
    pub(super) fn same_geometry(&self, other: &Self) -> bool {
        self.contours == other.contours
            && self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|(a, b)| a.at == b.at && a.kind == b.kind)
    }

    /// An intervening serif needs three nearby edges. Fitting may put two
    /// or even all three on the same grid line. Keep coincident runs and
    /// leave overlap and segment ownership to the original hint plan.
    pub(super) fn has_close_runs(&self) -> bool {
        const LIMIT: usize = 64;
        const FLAT_TOL: i64 = 16;
        // FreeType checks a 1.5 px gap before fitting. Allow another pixel
        // for the two endpoints rounding in opposite directions.
        const SPAN: i64 = 96 + 64;
        for axis in 0..2 {
            let mut runs = [0; LIMIT];
            let mut count = 0;
            for range in &self.contours {
                let pts = &self.nodes[range.clone()];
                if pts.len() < 2 {
                    continue;
                }
                let mut a = pts[pts.len() - 1].at;
                for node in pts {
                    let b = node.at;
                    if (a[axis] - b[axis]).abs() <= FLAT_TOL && a[1 - axis] != b[1 - axis] {
                        if count == LIMIT {
                            return true;
                        }
                        runs[count] = a[axis].midpoint(b[axis]);
                        count += 1;
                    }
                    a = b;
                }
            }
            if count >= 3 {
                runs[..count].sort_unstable();
                if runs[..count].windows(3).any(|r| r[2] - r[0] <= SPAN) {
                    return true;
                }
            }
        }
        false
    }

    #[inline]
    fn push(&mut self, kind: Kind, x: f32, y: f32) {
        if kind == Kind::Conic {
            self.conics = true;
            self.negative_control |= x < 0. || y < 0.;
        }
        let at = [(x * 64.).round() as i64, (y * 64.).round() as i64];
        self.nodes.push(Node { at, kind });
    }

    /// The Swash fallback presents the whole path at once.
    pub(super) fn new(points: &[Point], verbs: &[Verb]) -> Self {
        let mut outline = Self::path(points, verbs);
        for range in &mut outline.contours {
            range.end = range.start + Self::compact(&mut outline.nodes[range.clone()], None);
        }
        outline
    }

    fn path(points: &[Point], verbs: &[Verb]) -> Self {
        let mut outline = Self::default();
        let mut points = points.iter();
        for verb in verbs {
            let kinds: &[Kind] = match verb {
                Verb::MoveTo => {
                    outline.close();
                    &[Kind::On]
                }
                Verb::LineTo => &[Kind::On],
                Verb::QuadTo => &[Kind::Conic, Kind::On],
                Verb::CurveTo => &[Kind::Cubic, Kind::Cubic, Kind::On],
                Verb::Close => {
                    outline.close();
                    &[]
                }
            };
            for &kind in kinds {
                let Some(p) = points.next() else { break };
                outline.push(kind, p.x, p.y);
            }
        }
        outline.close();
        outline
    }

    /// Remove implied points only where they can affect rounding or styling.
    pub(super) fn prepare(
        &mut self,
        font: &Font,
        glyph: GlyphId,
        transformed: bool,
        tags: &mut Tags,
    ) {
        self.close();
        if !self.conics || (!transformed && !self.negative_control) {
            return;
        }
        let mut available = None;
        for (index, range) in self.contours.iter_mut().enumerate() {
            let contour = &mut self.nodes[range.clone()];
            if !Tags::needed(contour, transformed) {
                continue;
            }
            let flags = if *available.get_or_insert_with(|| tags.read(font, glyph).is_some()) {
                tags.aligned(index, contour)
            } else {
                None
            };
            range.end = range.start + Self::compact(contour, flags);
        }
    }

    fn compact(contour: &mut [Node], flags: Option<&[Kind]>) -> usize {
        if contour.len() <= 2 && flags.is_none() {
            return contour.len();
        }
        let mut next = flags.map(|f| f.iter().copied().peekable());
        // Compact in place, retaining the original neighbours at the seam.
        let first = contour[0];
        let mut before = contour[contour.len() - 1];
        let mut kept = 0;
        for i in 0..contour.len() {
            let point = contour[i];
            let keep = if let Some(tags) = &mut next {
                tags.next_if_eq(&point.kind).is_some()
            } else {
                let after = contour.get(i + 1).copied().unwrap_or(first);
                !point.is_midpoint(before, after)
            };
            if keep {
                contour[kept] = point;
                kept += 1;
            }
            before = point;
        }
        kept
    }

    /// Widen strokes by 1/24 em of a whole pixel size, to the right and up.
    pub(super) fn embolden(&mut self, ppem: f32) {
        let half = ppem.round() as i64 * 0xaaa / 1024 / 2;
        let mut area = 0;
        for range in &self.contours {
            let contour = &self.nodes[range.clone()];
            let mut last = contour[contour.len() - 1].at;
            for node in contour {
                area += (node.at[1] - last[1]) * (node.at[0] + last[0]);
                last = node.at;
            }
        }
        if half == 0 || area == 0 {
            return;
        }
        let clockwise = area < 0;
        for range in &self.contours {
            shift_contour(&mut self.nodes[range.clone()], half, clockwise);
        }
    }

    /// Shear by about twelve degrees.
    pub(super) fn slant(&mut self) {
        for node in &mut self.nodes {
            node.at[0] += mul_fix(node.at[1], 0x366a);
        }
    }

    /// Bound outline dimensions in device pixels before allocating any cells.
    pub(super) fn coverage(&mut self, overlap: bool, size: f32) -> Result<(Vec<u8>, Placement)> {
        let mut low = [i64::MAX; 2];
        let mut high = [i64::MIN; 2];
        for range in &self.contours {
            for node in &self.nodes[range.clone()] {
                for axis in 0..2 {
                    low[axis] = low[axis].min(node.at[axis]);
                    high[axis] = high[axis].max(node.at[axis]);
                }
            }
        }
        if low[0] > high[0] {
            return Ok((Vec::new(), Placement::default()));
        }
        let low = low.map(|v| v >> 6);
        let high = high.map(|v| (v + 63) >> 6);
        let [width, height] = [high[0] - low[0], high[1] - low[1]];
        let scale = if overlap { OVERSAMPLING } else { 1 };
        if width.max(height) > 8192 || width * height * scale * scale > 16_777_216 {
            return Err(Error::limit("Outline raster exceeds glyph surface limits"));
        }
        // The native smooth renderer rejects an outline more than 16 em wide
        // or tall as a bad glyph, independently of the page's work budget.
        let ppem = size.round().max(1.) as i64;
        if width.max(height) > 16 * ppem
            || low.iter().any(|&v| v < -0x100_0000)
            || high.iter().any(|&v| v >= 0x100_0000)
        {
            return Err(Error::new(
                Status::Font,
                "Glyph outline exceeds the font scale",
            ));
        }
        let placement = Placement {
            left: low[0] as i32,
            top: high[1] as i32,
            width: width as u32,
            height: height as u32,
        };
        // Large glyphs stay within the same surface limits but must not
        // keep a large allocation alive for the rest of a page.
        let mut large = Raster::default();
        let raster = if width * height * scale * scale <= 65_536 {
            &mut self.raster
        } else {
            &mut large
        };
        raster.reset(width * scale, height * scale);
        for range in &self.contours {
            let contour = &mut self.nodes[range.clone()];
            for node in &mut *contour {
                for (value, low) in node.at.iter_mut().zip(low) {
                    *value = (*value - (low << 6)) * scale;
                }
            }
            raster.contour(contour);
        }
        Ok((raster.sweep(overlap), placement))
    }
}

/// Move every point along the bisector of its edges.
#[allow(clippy::many_single_char_names)]
fn shift_contour(contour: &mut [Node], half: i64, clockwise: bool) {
    let count = contour.len();
    let next = |i: usize| if i + 1 < count { i + 1 } else { 0 };
    let mut incoming = ([0_i64; 2], 0_i64);
    // The first edge which moved points, with its end.
    let mut anchor: Option<(usize, (Vector, i64))> = None;
    let (mut i, mut j) = (contour.len() - 1, 0);
    while j != i && anchor.is_none_or(|(k, _)| i != k) {
        let outgoing = match anchor {
            Some((k, edge)) if k == j => edge,
            _ => {
                let mut edge = [
                    contour[j].at[0] - contour[i].at[0],
                    contour[j].at[1] - contour[i].at[1],
                ];
                let length = normalize(&mut edge);
                if length == 0 {
                    j = next(j);
                    continue;
                }
                (edge, length)
            }
        };
        if incoming.1 == 0 {
            i = j;
        } else {
            anchor.get_or_insert((i, incoming));
            let ((a, l_in), (b, l_out)) = (incoming, outgoing);
            let mut shift = [0; 2];
            let d = mul_fix(a[0], b[0]) + mul_fix(a[1], b[1]);
            // Turns of more than about 160 degrees keep their point.
            if d > -0xf000 {
                let d = d + 0x10000;
                let sign = if clockwise { 1 } else { -1 };
                let bisector = [-sign * (a[1] + b[1]), sign * (a[0] + b[0])];
                let q = -sign * (mul_fix(b[0], a[1]) - mul_fix(b[1], a[0]));
                let l = l_in.min(l_out);
                shift = if mul_fix(half, q) <= mul_fix(l, d) {
                    bisector.map(|v| mul_div(v, half, d))
                } else {
                    bisector.map(|v| mul_div(v, l, q))
                };
            }
            while i != j {
                contour[i].at[0] += half + shift[0];
                contour[i].at[1] += half + shift[1];
                i = next(i);
            }
        }
        incoming = outgoing;
        j = next(j);
    }
}

#[derive(Clone, Copy, Default)]
struct Cell {
    cover: i32,
    area: i32,
}

impl Cell {
    fn alpha(self, cover: &mut i32) -> u8 {
        *cover = cover.wrapping_add(self.cover.wrapping_mul(2 * UNIT as i32));
        let value = cover.wrapping_sub(self.area) >> (2 * BITS + 1 - 8);
        if value < 0 { !value } else { value }.min(255) as u8
    }
}

/// Signed areas of the edges in every pixel.
#[derive(Default)]
struct Raster {
    width: i64,
    height: i64,
    cells: Vec<Cell>,
    arcs: Vec<[Vector; 4]>,
    /// Index of the current cell. The last one collects edges outside.
    cell: usize,
    at: Vector,
}

impl Raster {
    fn reset(&mut self, width: i64, height: i64) {
        self.width = width;
        self.height = height;
        self.cell = (width * height) as usize;
        self.cells.clear();
        self.cells.resize(self.cell + 1, Cell::default());
        self.at = [0; 2];
    }

    fn enter(&mut self, x: i64, y: i64) {
        self.cell = if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            (y * self.width + x) as usize
        } else {
            self.cells.len() - 1
        };
    }

    fn add(&mut self, dy: i64, x: i64) {
        let cell = &mut self.cells[self.cell];
        cell.cover = cell.cover.wrapping_add(dy as i32);
        cell.area = cell.area.wrapping_add((dy * x) as i32);
    }

    fn contour(&mut self, nodes: &[Node]) {
        let point = |at: Vector| at.map(|v| v * (UNIT / 64));
        let count = nodes.len();
        let middle = |a: Vector, b: Vector| [a[0].midpoint(b[0]), a[1].midpoint(b[1])];
        // Start on the curve, or between the last and the first control.
        let last = nodes[count - 1];
        let (start, mut i, end) = match nodes[0].kind {
            Kind::On => (nodes[0].at, 1, count),
            _ if last.kind == Kind::On => (last.at, 0, count - 1),
            _ => (middle(nodes[0].at, last.at), 0, count),
        };
        self.at = point(start);
        self.enter(self.at[0] >> BITS, self.at[1] >> BITS);
        while i < end {
            let current = nodes[i];
            i += 1;
            match current.kind {
                Kind::On => self.line(point(current.at)),
                Kind::Conic => {
                    let to = if i >= end {
                        start
                    } else if nodes[i].kind == Kind::On {
                        i += 1;
                        nodes[i - 1].at
                    } else {
                        middle(current.at, nodes[i].at)
                    };
                    self.conic(point(current.at), point(to));
                }
                Kind::Cubic => {
                    let second = nodes.get(i).unwrap_or(&nodes[0]).at;
                    let to = if i + 1 < end { nodes[i + 1].at } else { start };
                    i += 2;
                    self.cubic(point(current.at), point(second), point(to));
                }
            }
        }
        if self.at != point(start) {
            self.line(point(start));
        }
    }

    fn line(&mut self, to: Vector) {
        let from = std::mem::replace(&mut self.at, to);
        let [mut ex, mut ey] = from.map(|v| v >> BITS);
        let [last_x, last_y] = to.map(|v| v >> BITS);
        if (ey >= self.height && last_y >= self.height) || (ey < 0 && last_y < 0) {
            return;
        }
        let [mut fx, mut fy] = from.map(|v| v & (UNIT - 1));
        let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
        if ex == last_x && ey == last_y {
            // Everything is in one cell.
        } else if dy == 0 {
            self.enter(last_x, last_y);
            return;
        } else if dx == 0 {
            let (exit, step) = if dy > 0 { (UNIT, 1) } else { (0, -1) };
            while ey != last_y {
                self.add(exit - fy, fx * 2);
                fy = UNIT - exit;
                ey += step;
                self.enter(ex, ey);
            }
        } else {
            // The product tells through which side the line leaves a cell.
            let mut prod = dx * fy - dy * fx;
            let reciprocal = |crossed: bool, d: i64| if crossed { 0xffff_ffff / d } else { 0 };
            let (rx, ry) = (reciprocal(ex != last_x, dx), reciprocal(ey != last_y, dy));
            let divide = |a: i64, r: i64| {
                let product = a.cast_unsigned().wrapping_mul(r.cast_unsigned());
                i64::from((product >> 32) as i32)
            };
            while ex != last_x || ey != last_y {
                if prod - dx * UNIT > 0 && prod <= 0 {
                    let y = divide(-prod, -rx);
                    prod -= dy * UNIT;
                    self.add(y - fy, fx);
                    (fx, fy) = (UNIT, y);
                    ex -= 1;
                } else if prod - dx * UNIT + dy * UNIT > 0 && prod - dx * UNIT <= 0 {
                    prod -= dx * UNIT;
                    let x = divide(-prod, ry);
                    self.add(UNIT - fy, fx + x);
                    (fx, fy) = (x, 0);
                    ey += 1;
                } else if prod + dy * UNIT >= 0 && prod - dx * UNIT + dy * UNIT <= 0 {
                    prod += dy * UNIT;
                    let y = divide(prod, rx);
                    self.add(y - fy, fx + UNIT);
                    (fx, fy) = (0, y);
                    ex += 1;
                } else {
                    let x = divide(prod, -ry);
                    prod += dx * UNIT;
                    self.add(-fy, fx + x);
                    (fx, fy) = (x, UNIT);
                    ey -= 1;
                }
                self.enter(ex, ey);
            }
        }
        let [end_x, end_y] = to.map(|v| v & (UNIT - 1));
        self.add(end_y - fy, fx + end_x);
    }

    fn outside(&self, rows: &[i64]) -> bool {
        rows.iter().all(|y| y >> BITS >= self.height) || rows.iter().all(|&y| y < 0)
    }

    #[allow(clippy::many_single_char_names)]
    fn conic(&mut self, control: Vector, to: Vector) {
        let from = self.at;
        if self.outside(&[from[1], control[1], to[1]]) {
            self.at = to;
            return;
        }
        let b = [control[0] - from[0], control[1] - from[1]];
        let a = [to[0] - control[0] - b[0], to[1] - control[1] - b[1]];
        let mut deviation = a[0].abs().max(a[1].abs());
        if deviation <= UNIT / 4 {
            self.line(to);
            return;
        }
        // Each bisection reduces the deviation fourfold.
        let mut shift = 16;
        while deviation > UNIT / 4 {
            deviation >>= 2;
            shift -= 1;
        }
        let mut r = a.map(|v| v << (2 * shift));
        let mut q = [(b[0] << (shift + 17)) + r[0], (b[1] << (shift + 17)) + r[1]];
        r = r.map(|v| v * 2);
        let mut p = from.map(|v| v << 32);
        for _ in 0..0x10000 >> shift {
            for axis in 0..2 {
                p[axis] += q[axis];
                q[axis] += r[axis];
            }
            self.line(p.map(|v| v >> 32));
        }
    }

    fn cubic(&mut self, first: Vector, second: Vector, to: Vector) {
        let from = self.at;
        if self.outside(&[from[1], first[1], second[1], to[1]]) {
            self.at = to;
            return;
        }
        // Arcs are kept from their end to their start.
        self.arcs.push([to, second, first, from]);
        while let Some(arc) = self.arcs.pop() {
            let flat = self.arcs.len() >= 48
                || (0..2).all(|i| {
                    let [a, b, c, d] = arc.map(|p| p[i]);
                    (2 * a - 3 * b + d).abs() <= UNIT / 2 && (a - 3 * c + 2 * d).abs() <= UNIT / 2
                });
            if flat {
                self.line(arc[0]);
                continue;
            }
            let (mut near, mut far) = (arc, arc);
            for i in 0..2 {
                let [p0, p1, p2, p3] = arc.map(|p| p[i]);
                let (a, b, c) = (p0 + p1, p1 + p2, p2 + p3);
                let (left, right) = (a + b, c + b);
                let middle = (left + right) >> 3;
                for (point, value) in near.iter_mut().zip([middle, right >> 2, c >> 1, p3]) {
                    point[i] = value;
                }
                for (point, value) in far.iter_mut().zip([p0, a >> 1, left >> 2, middle]) {
                    point[i] = value;
                }
            }
            self.arcs.extend([far, near]);
        }
    }

    /// Accumulate the areas of each row, with the first row on top.
    fn sweep(&self, overlap: bool) -> Vec<u8> {
        const SIDE: usize = OVERSAMPLING as usize;
        let width = self.width as usize;
        let count = width * self.height as usize;
        if count == 0 {
            return Vec::new();
        }
        let rows = self.cells[..count].chunks_exact(width);
        if !overlap {
            let mut data = vec![0; count];
            for (line, cells) in data.chunks_exact_mut(width).rev().zip(rows) {
                let mut cover = 0;
                for (pixel, cell) in line.iter_mut().zip(cells) {
                    *pixel = cell.alpha(&mut cover);
                }
            }
            return data;
        }
        // Fold each 4x4 group straight into the output, retaining the
        // smooth rasterizer's rounding of each individual subpixel.
        let mut data = vec![0; count / (SIDE * SIDE)];
        let across = width / SIDE;
        for (i, cells) in rows.rev().enumerate() {
            let start = i / SIDE * across;
            let mut cover = 0;
            let (groups, _) = cells.as_chunks::<SIDE>();
            for (pixel, group) in data[start..start + across].iter_mut().zip(groups) {
                let mut sum = u32::from(*pixel);
                for cell in group {
                    sum += (u32::from(cell.alpha(&mut cover)) + 8) / 16;
                }
                *pixel = sum.min(255) as u8;
            }
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DrawMemory, Glyph, GlyphId, Kind, Outline, OutlineGlyph, PathSink, Point, Tags, Verb,
    };
    use crate::FontSet;
    use std::path::Path;

    fn test_font() -> FontSet {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../bindings/assets/NotoSans-Regular.ttf");
        FontSet::open(path).unwrap()
    }

    #[test]
    fn coincident_runs_reach_the_serif_check() {
        let mut outline = Outline::default();
        // The two horizontal edges coinciding after grid fitting can still
        // be distinct in the auto-hinter's unrounded edge list.
        outline.move_to(0., 0.);
        outline.line_to(6., 0.);
        outline.line_to(6., 1.);
        outline.line_to(3., 1.);
        outline.line_to(1., 1.);
        outline.close();
        assert!(outline.has_close_runs());

        outline.clear();
        outline.move_to(0., 0.);
        outline.line_to(6., 0.);
        outline.line_to(6., 4.);
        outline.line_to(0., 4.);
        outline.close();
        assert!(!outline.has_close_runs());
    }

    #[test]
    fn control_values_keep_full_scale_before_grid_fitting() {
        let font = test_font();
        // FreeType control points in 26.6 pixels before rasterization. The
        // dash jumps by a full pixel if its control value loses precision.
        for (ch, size, index, expected) in [
            ('—', 17., 0, [44, 244]),
            ('—', 17.5, 0, [45, 240]),
            ('—', 17.5, 1, [45, 325]),
            ('B', 17.5, 7, [562, 432]),
            ('M', 24., 1, [272, 955]),
            ('g', 24., 14, [149, -333]),
            ('Í', 17.5, 12, [356, 1074]),
            ('Í', 24., 4, [190, 978]),
        ] {
            let gid = font.nominal_glyph(0, u32::from(ch));
            let mut outline = Outline::default();
            font.scaler(0, size)
                .unwrap()
                .outline(GlyphId::new(gid))
                .unwrap()
                .draw(DrawMemory::Scratch, &mut outline)
                .unwrap();
            let actual = outline.nodes[index].at;
            assert_eq!(actual, expected, "{ch} at {size}px");
        }
    }

    #[test]
    fn reusing_the_pen_keeps_rasters_separate_and_bounded() {
        let mut pen = Outline::default();
        for (size, overlap) in [
            (9, false),
            (3, true),
            (65, true),
            (8, false),
            (0, false),
            (4, true),
        ] {
            pen.clear();
            let edge = size as f32;
            pen.move_to(0., 0.);
            pen.line_to(edge, 0.);
            pen.line_to(edge, edge);
            pen.line_to(0., edge);
            pen.close();
            let (data, placement) = pen.coverage(overlap, 64.).unwrap();
            assert_eq!((placement.width, placement.height), (size, size));
            assert_eq!(data, vec![255; (size * size) as usize]);
            assert!(pen.raster.cells.len() <= 65_537);
        }
        pen.clear();
        pen.move_to(0., 0.);
        pen.line_to(8193., 1.);
        pen.close();
        assert!(pen.coverage(false, 1024.).is_err());
    }

    #[test]
    fn flag_runs_end_before_coordinates() {
        let mut tags = Tags::default();
        // Three on-curve points, a cubic and a quadratic. The remaining
        // byte is a coordinate and must not start another flag run.
        tags.simple_flags(&[0x09, 2, 0x80, 0, 0xff], 5).unwrap();
        assert_eq!(
            tags.kinds,
            [Kind::On, Kind::On, Kind::On, Kind::Cubic, Kind::Conic]
        );
        let mut full = Tags::default();
        full.simple_flags(&[0x08, 255], 256).unwrap();
        assert_eq!(full.kinds, [Kind::Conic; 256]);
        for bad in [&[0x09][..], &[0x09, 2], &[1, 0x08, 1], &[0]] {
            assert!(Tags::default().simple_flags(bad, 2).is_none());
        }
    }

    #[test]
    fn reused_tags_match_simple_and_composite_outlines() {
        let font = test_font();
        let scaler = font.scaler(0, 17.).unwrap();
        let mut tags = Tags::default();
        let mut composite = false;
        for ch in ['B', 'é', 'Í', 'g'] {
            let gid = GlyphId::new(font.nominal_glyph(0, u32::from(ch)));
            tags.read(scaler.font(), gid).unwrap();
            let outline = scaler.font().outline_glyphs().get(gid).unwrap();
            if let OutlineGlyph::Glyf(glyf) = &outline {
                composite |= matches!(glyf.plan().glyph_data, Some(Glyph::Composite(_)));
            }
            let mut expected = Tags {
                offsets: vec![0],
                ..Tags::default()
            };
            outline
                .draw_unscaled(DrawMemory::Scratch, &mut expected)
                .unwrap();
            assert_eq!(tags.offsets, expected.offsets, "{ch}");
            assert_eq!(tags.kinds, expected.kinds, "{ch}");
        }
        assert!(composite);
    }

    #[test]
    fn synthetic_weight_keeps_explicit_midpoints() {
        use crate::render::gray::Gray;

        let font = test_font();
        let mut gray = Gray::default();
        // In B at 17px a real on-curve point lands exactly between two
        // controls. Synthetic weight must move all 35 original points.
        for (ch, count) in [('B', 35), ('g', 44)] {
            let gid = font.nominal_glyph(0, u32::from(ch));
            let (outline, _) = gray.outline(&font, 0, 17., gid as u16, true).unwrap();
            assert_eq!(
                outline
                    .contours
                    .iter()
                    .map(ExactSizeIterator::len)
                    .sum::<usize>(),
                count
            );
        }
    }

    #[test]
    fn a_near_midpoint_must_survive_scan_conversion() {
        let verbs = [Verb::MoveTo, Verb::QuadTo, Verb::QuadTo, Verb::Close];
        // At 24px the inner contour of a hinted g has a point at 415.
        // Its neighbours would imply 414. Check the sign below the baseline too.
        for sign in [-1., 1.] {
            let point = |y: f32| Point::new(3.5, sign * y / 64.);
            for (middle, count) in [(415., 4), (414., 3)] {
                let start = Point::new(7., 0.);
                let points = [start, point(561.), point(middle), point(268.), start];
                let path = Outline::path(&points, &verbs);
                assert_eq!(
                    Tags::needed(&path.nodes[path.contours[0].clone()], false),
                    sign < 0. && count == 3
                );
                assert_eq!(
                    Tags::needed(&path.nodes[path.contours[0].clone()], true),
                    count == 3
                );
                let outline = Outline::new(&points, &verbs);
                assert_eq!(outline.contours[0].len(), count);
            }
        }
    }
}
