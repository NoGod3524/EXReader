// SPDX-License-Identifier: MIT

//! Exact area coverage of glyph outlines. Points stay on the 26.6 grid of the
//! scaler, and slopes, curve segments and synthetic weights round like the
//! smooth rasterizer of FreeType (FreeType License), which paints the text of
//! the C engine.

use swash::zeno::{Placement, Point, Verb};

const BITS: u32 = 8;
const UNIT: i64 = 1 << BITS;
/// Subpixels per axis which average overlapping contours.
const OVERSAMPLING: i64 = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    On,
    Conic,
    Cubic,
}

type Vector = [i64; 2];

#[derive(Clone, Copy)]
struct Node {
    at: Vector,
    kind: Kind,
}

/// Closed contours in 1/64 pixels. The y axis points up.
#[derive(Default)]
pub(super) struct Outline {
    contours: Vec<Vec<Node>>,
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

impl Outline {
    /// Take over a scaled path. TrueType outlines imply the points in the
    /// middle of two controls, which synthetic styles must not see.
    pub(super) fn new(points: &[Point], verbs: &[Verb]) -> Self {
        let grid = |p: &Point| [(p.x * 64.).round() as i64, (p.y * 64.).round() as i64];
        let mut outline = Self::default();
        let mut points = points.iter().map(grid);
        let mut contour: Vec<Node> = Vec::new();
        for verb in verbs {
            let kinds: &[Kind] = match verb {
                Verb::MoveTo => {
                    outline.close(std::mem::take(&mut contour));
                    &[Kind::On]
                }
                Verb::LineTo => &[Kind::On],
                Verb::QuadTo => &[Kind::Conic, Kind::On],
                Verb::CurveTo => &[Kind::Cubic, Kind::Cubic, Kind::On],
                Verb::Close => {
                    outline.close(std::mem::take(&mut contour));
                    &[]
                }
            };
            for &kind in kinds {
                let Some(at) = points.next() else { break };
                contour.push(Node { at, kind });
            }
        }
        outline.close(contour);
        outline
    }

    fn close(&mut self, mut contour: Vec<Node>) {
        // A path returns to its start, but a contour closes by itself.
        if contour.len() > 1
            && let (Some(first), Some(last)) = (contour.first(), contour.last())
            && last.kind == Kind::On
            && first.at == last.at
        {
            contour.pop();
        }
        let count = contour.len();
        let node = |i: usize| contour[i % count];
        let nodes = (0..count).filter(|&i| {
            let (before, after) = (node(i + count - 1), node(i + 1));
            let off = |axis: usize| before.at[axis] + after.at[axis] - 2 * node(i).at[axis];
            !(count > 2
                && node(i).kind == Kind::On
                && before.kind == Kind::Conic
                && after.kind == Kind::Conic
                && off(0).abs().max(off(1).abs()) <= 1)
        });
        let nodes: Vec<Node> = nodes.map(node).collect();
        if !nodes.is_empty() {
            self.contours.push(nodes);
        }
    }

    /// Widen strokes by 1/24 em of a whole pixel size, to the right and up.
    pub(super) fn embolden(&mut self, ppem: f32) {
        let half = ppem.round() as i64 * 0xaaa / 1024 / 2;
        let mut area = 0;
        for contour in &self.contours {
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
        for contour in &mut self.contours {
            shift_contour(contour, half, clockwise);
        }
    }

    /// Shear by about twelve degrees.
    pub(super) fn slant(&mut self) {
        for node in self.contours.iter_mut().flatten() {
            node.at[0] += mul_fix(node.at[1], 0x366a);
        }
    }

    /// Coverage of the nonzero area, or `None` above the surface limits.
    pub(super) fn coverage(&self, overlap: bool) -> Option<(Vec<u8>, Placement)> {
        let mut low = [i64::MAX; 2];
        let mut high = [i64::MIN; 2];
        for node in self.contours.iter().flatten() {
            for axis in 0..2 {
                low[axis] = low[axis].min(node.at[axis]);
                high[axis] = high[axis].max(node.at[axis]);
            }
        }
        if low[0] > high[0] {
            return Some((Vec::new(), Placement::default()));
        }
        let low = low.map(|v| v >> 6);
        let high = high.map(|v| (v + 63) >> 6);
        let [width, height] = [high[0] - low[0], high[1] - low[1]];
        if width.max(height) > 8192 || width * height > 16_777_216 {
            return None;
        }
        let placement = Placement {
            left: i32::try_from(low[0]).ok()?,
            top: i32::try_from(high[1]).ok()?,
            width: width as u32,
            height: height as u32,
        };
        let scale = if overlap { OVERSAMPLING } else { 1 };
        let mut raster = Raster::new(width * scale, height * scale);
        for contour in &self.contours {
            let mut contour = contour.clone();
            for node in &mut contour {
                for (value, low) in node.at.iter_mut().zip(low) {
                    *value = (*value - (low << 6)) * scale;
                }
            }
            raster.contour(&contour);
        }
        let fine = raster.sweep();
        if !overlap {
            return Some((fine, placement));
        }
        let mut data = vec![0_u8; (width * height) as usize];
        let across = (width * scale) as usize;
        let side = OVERSAMPLING as usize;
        for (i, value) in fine.into_iter().enumerate() {
            let cover = (u32::from(value) + 8) / 16;
            let pixel = &mut data[i / across / side * width as usize + i % across / side];
            let sum = u32::from(*pixel) + cover;
            *pixel = (sum - (sum >> 8)) as u8;
        }
        Some((data, placement))
    }
}

/// Move every point along the bisector of its edges.
#[allow(clippy::many_single_char_names)]
fn shift_contour(contour: &mut [Node], half: i64, clockwise: bool) {
    let next = |i: usize| if i + 1 < contour.len() { i + 1 } else { 0 };
    let mut points: Vec<Vector> = contour.iter().map(|node| node.at).collect();
    let mut incoming = ([0_i64; 2], 0_i64);
    // The first edge which moved points, with its end.
    let mut anchor: Option<(usize, (Vector, i64))> = None;
    let (mut i, mut j) = (contour.len() - 1, 0);
    while j != i && anchor.is_none_or(|(k, _)| i != k) {
        let outgoing = match anchor {
            Some((k, edge)) if k == j => edge,
            _ => {
                let mut edge = [points[j][0] - points[i][0], points[j][1] - points[i][1]];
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
                points[i][0] += half + shift[0];
                points[i][1] += half + shift[1];
                i = next(i);
            }
        }
        incoming = outgoing;
        j = next(j);
    }
    for (node, at) in contour.iter_mut().zip(points) {
        node.at = at;
    }
}

#[derive(Clone, Copy, Default)]
struct Cell {
    cover: i32,
    area: i32,
}

/// Signed areas of the edges in every pixel.
struct Raster {
    width: i64,
    height: i64,
    cells: Vec<Cell>,
    /// Index of the current cell. The last one collects edges outside.
    cell: usize,
    at: Vector,
}

impl Raster {
    fn new(width: i64, height: i64) -> Self {
        let count = (width * height) as usize;
        Self {
            width,
            height,
            cells: vec![Cell::default(); count + 1],
            cell: count,
            at: [0; 2],
        }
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
        let node = |i: usize| nodes[i % count];
        let middle = |a: Vector, b: Vector| [a[0].midpoint(b[0]), a[1].midpoint(b[1])];
        // Start on the curve, or between the last and the first control.
        let last = node(count - 1);
        let (start, mut i, end) = match node(0).kind {
            Kind::On => (node(0).at, 1, count),
            _ if last.kind == Kind::On => (last.at, 0, count - 1),
            _ => (middle(node(0).at, last.at), 0, count),
        };
        self.at = point(start);
        self.enter(self.at[0] >> BITS, self.at[1] >> BITS);
        while i < end {
            let current = node(i);
            i += 1;
            match current.kind {
                Kind::On => self.line(point(current.at)),
                Kind::Conic => {
                    let to = if i >= end {
                        start
                    } else if node(i).kind == Kind::On {
                        i += 1;
                        node(i - 1).at
                    } else {
                        middle(current.at, node(i).at)
                    };
                    self.conic(point(current.at), point(to));
                }
                Kind::Cubic => {
                    let second = node(i).at;
                    let to = if i + 1 < end { node(i + 1).at } else { start };
                    i += 2;
                    self.cubic(point(current.at), point(second), point(to));
                }
            }
        }
        self.line(point(start));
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
        let mut arcs = vec![[to, second, first, from]];
        while let Some(arc) = arcs.pop() {
            let flat = arcs.len() >= 48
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
            arcs.extend([far, near]);
        }
    }

    /// Accumulate the areas of each row, with the first row on top.
    fn sweep(&self) -> Vec<u8> {
        let mut data = vec![0; (self.width * self.height) as usize];
        let width = self.width.max(1) as usize;
        let rows = self.cells[..data.len()].chunks_exact(width);
        for (line, cells) in data.chunks_exact_mut(width).rev().zip(rows) {
            let mut cover = 0_i32;
            for (pixel, cell) in line.iter_mut().zip(cells) {
                cover = cover.wrapping_add(cell.cover.wrapping_mul(2 * UNIT as i32));
                let value = cover.wrapping_sub(cell.area) >> (2 * BITS + 1 - 8);
                *pixel = if value < 0 { !value } else { value }.min(255) as u8;
            }
        }
        data
    }
}
