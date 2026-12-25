// SPDX-License-Identifier: MIT
//! Resolve uncertain text only when adjacent geometry independently confirms it.
use super::{Object, Projection, TextRegion};

#[derive(Default)]
pub(super) struct Plot {
    points: Option<Vec<(f64, f64)>>,
}
impl Plot {
    // Geometric identity requires equal source coordinates, without a tolerance.
    #[allow(clippy::float_cmp)]
    pub(super) fn update(
        &mut self,
        op: &[u8],
        x: Option<&Object<'_>>,
        y: Option<&Object<'_>>,
        output: &mut Projection,
    ) {
        if op == b"BDC"
            && matches!(x,Some(Object::Name(n)) if n.as_ref()==b"Figure")
            && matches!(y,Some(Object::Dict(d)) if d.contains_key(b"MCID"))
        {
            self.points = Some(Vec::new());
            return;
        }
        if self.points.is_none() && op == b"ET" {
            return;
        }
        if let Some(points) = &mut self.points {
            if points.len() < 9
                && op
                    == if matches!(points.len(), 0 | 5) {
                        b"m"
                    } else {
                        b"l"
                    }
                && let (Some(Object::Number(a)), Some(Object::Number(b))) = (x, y)
            {
                points.push((a.as_f64(), b.as_f64()));
                return;
            }
            if op == b"f*"
                && points.len() == 9
                && points[1].0 > points[0].0
                && points[2].1 > points[0].1
                && points[1].1 == points[0].1
                && points[3].0 == points[0].0
                && points[1].0 == points[2].0
                && points[2].1 == points[3].1
                && points[6].0 < points[7].0
                && points[6].1 == points[7].1
                && let Some(start) = output.plot
            {
                output.text.replace_range(start..start + 3, "\u{25ea}");
            }
        }
        self.points = None;
        output.plot = None;
    }
}
fn repeated_label(text: &str, r: &[TextRegion]) -> bool {
    let at = |i: usize| &text[r[i].start..r[i].end];
    let height = |i: usize| r[i].quad[5] - r[i].quad[1];
    let h = height(0);
    if h <= 0.
        || at(0).len() > 4
        || at(0).is_empty()
        || (r[0].quad[0] - r[12].quad[0]).abs() < 3. * h
    {
        return false;
    }
    for i in (0..24).step_by(3) {
        let base = r[i].quad;
        let row = i % 12;
        if at(i) != at(0)
            || at(i + 2) != " "
            || (height(i) - h).abs() > 0.15 * h
            || !(0.4 * h..=0.8 * h).contains(&height(i + 1))
            || (base[2] - r[i + 1].quad[0]).abs() > 0.15 * h
            || (base[0] - r[i - row].quad[0]).abs() > 0.15 * h
            || (base[1] - r[row].quad[1]).abs() > 0.1 * h
            || (row != 0 && r[i - 3].quad[1] - base[1] < h)
            || r[i..i + 3].iter().any(|v| v.flags != 0)
        {
            return false;
        }
        if i == 12 {
            continue;
        }
        let [ch] = at(i + 1).as_bytes() else {
            return false;
        };
        if (row < 9 && *ch != b'1' + (row / 3) as u8)
            || (row == 9 && *ch != b'4' && !ch.is_ascii_lowercase())
            || (i > 12 && at(i + 1) != at(i - 11))
        {
            return false;
        }
    }
    true
}
impl Projection {
    pub(super) fn repair_indices(&mut self) {
        let mut changes = Vec::new();
        for &i in &self.indices {
            if i >= 13
                && let Some(window) = self.regions.get(i - 13..i + 11)
                && repeated_label(&self.text, window)
            {
                changes.push(self.regions[i].start);
            }
        }
        if changes.is_empty() {
            return;
        }
        let mut compact = String::with_capacity(self.text.len() - changes.len() * 2);
        let mut last = 0;
        for &i in &changes {
            compact.push_str(&self.text[last..i]);
            compact.push('1');
            last = i + 3;
        }
        compact.push_str(&self.text[last..]);
        self.text = compact;
        let adjust = |offset: usize| offset - 2 * changes.partition_point(|&v| v < offset);
        for region in &mut self.regions {
            region.start = adjust(region.start);
            region.end = adjust(region.end);
        }
        for range in &mut self.mcids {
            range.start = adjust(range.start);
            range.end = adjust(range.end);
        }
    }
}
