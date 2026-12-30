// SPDX-License-Identifier: MIT
//! Constant spans in RGB transparency groups. Equal source samples alone
//! are insufficient: a non-isolated blend reads the enclosing backdrops.

use super::{
    Bitmap, Bounds, Buffer, GROUP_RGB, Layer, PdfBlendMode, PdfCanvas, SAMPLES, apply_matrix,
};

fn uniform<T: PartialEq>(row: &[T]) -> bool {
    row.iter().all(|v| *v == row[0])
}

fn rgba_uniform(bitmap: &Bitmap, at: usize, len: usize) -> bool {
    bitmap.channels == 4 && uniform(&bitmap.pixels.as_chunks::<4>().0[at..at + len])
}

impl Layer {
    pub(super) fn uniform_row(&self, r: Bounds, y: u32) -> bool {
        if !self.region.contains(r.l, y) || !self.region.contains(r.r - 1, y) {
            return false;
        }
        let at = self.region.index(r.l, y);
        let len = r.width() as usize;
        match &self.data {
            Buffer::Rgb(data) => {
                let first = data[at].map(f32::to_bits);
                data[at..at + len]
                    .iter()
                    .all(|v| v.map(f32::to_bits) == first)
            }
            Buffer::Isolated(bitmap, shape) if shape.is_empty() => rgba_uniform(bitmap, at, len),
            _ => false,
        }
    }
}

impl PdfCanvas<'_> {
    pub(super) fn can_repeat(&self, r: Bounds) -> bool {
        r.width() >= 8
            && self.state.soft.is_none()
            && match self.layers.last() {
                None => self.bitmap.channels == 4,
                Some(layer) if layer.space == GROUP_RGB => match &layer.data {
                    Buffer::Rgb(_) => true,
                    Buffer::Isolated(_, shape) => shape.is_empty(),
                    _ => false,
                },
                _ => false,
            }
    }

    /// Use only inside a layer checked by can_repeat. The source and the
    /// clip have one value throughout the row. Normal source-over needs
    /// just the destination. Other blends read through the first isolated
    /// group, or all the way down to the page.
    pub(super) fn same_backdrop(&self, r: Bounds, y: u32, mode: PdfBlendMode) -> bool {
        let at = (y * self.width() + r.l) as usize;
        let len = r.width() as usize;
        let clip = if let Some(span) = &self.state.span {
            span.row(y, self.width())
                .map(|row| &row[r.l as usize..r.r as usize])
        } else {
            self.state.clip.as_ref().map(|m| &m[at..at + len])
        };
        if clip.is_some_and(|row| !uniform(row)) {
            return false;
        }
        for layer in self.layers.iter().rev() {
            if !layer.uniform_row(r, y) {
                return false;
            }
            if layer.isolated || mode == PdfBlendMode::Normal {
                return true;
            }
        }
        self.paper.is_some() || rgba_uniform(&self.bitmap, at, len)
    }

    pub(super) fn repeat_row(&mut self, r: Bounds, y: u32) {
        fn extend<T: Copy>(buf: &mut [T], at: usize, len: usize) {
            let first = buf[at];
            buf[at + 1..at + len].fill(first);
        }
        let at = self.region().index(r.l, y);
        let len = r.width() as usize;
        match self.layers.last_mut().map(|layer| &mut layer.data) {
            None => extend(self.bitmap.pixels.as_chunks_mut::<4>().0, at, len),
            Some(Buffer::Isolated(bitmap, _)) => {
                extend(bitmap.pixels.as_chunks_mut::<4>().0, at, len);
            }
            Some(Buffer::Rgb(buf)) => extend(buf, at, len),
            _ => unreachable!(),
        }
    }
}

impl Bounds {
    pub(super) fn samples(self, repeat: bool) -> std::ops::Range<u32> {
        if repeat {
            self.l..self.l + 1
        } else {
            self.columns()
        }
    }

    /// A one-texel image (including any mask) is constant wherever all
    /// four taps land inside it. Test both endpoints of the affine span.
    pub(super) fn inside_image(self, y: u32, inv: [f64; 6], origin: [f64; 2]) -> bool {
        [self.l, self.r - 1].into_iter().all(|x| {
            SAMPLES.into_iter().all(|(dx, dy)| {
                let (u, v) = apply_matrix(
                    inv,
                    f64::from(x) + origin[0] + dx,
                    f64::from(y) + origin[1] + dy,
                );
                (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v)
            })
        })
    }
}
