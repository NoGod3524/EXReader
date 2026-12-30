// SPDX-License-Identifier: MIT
//! Large image filters can work on disjoint ranges of device rows. All
//! sampling positions, clips and dither coordinates remain page-relative.
//! The caller validates the source and charges the whole image first.

use super::{Bounds, Result, Target};
use crate::renderer::bands;
use exreader_core::error::Control;

pub(super) struct Band<'a> {
    pub area: Bounds,
    pub target: Target<'a>,
    pub samples: Option<&'a mut [u8]>,
}

impl Band<'_> {
    /// The canvas can be wider and start higher than the clipped image.
    /// Its cache entry is always tightly packed to the image rectangle.
    fn split(self, y: u32) -> (Self, Self) {
        let Self {
            area,
            target,
            samples,
        } = self;
        let Target {
            pixels,
            region,
            width,
            state,
            isolated,
        } = target;
        let top = (y - region.t) as usize * region.width() as usize;
        let (above, below) = pixels.split_at_mut(top);
        let (upper, lower) = if let Some(bytes) = samples {
            let stride = bytes.len() / area.height() as usize;
            let (a, b) = bytes.split_at_mut((y - area.t) as usize * stride);
            (Some(a), Some(b))
        } else {
            (None, None)
        };
        (
            Self {
                area: Bounds { b: y, ..area },
                target: Target {
                    pixels: above,
                    region: Bounds { b: y, ..region },
                    width,
                    state,
                    isolated,
                },
                samples: upper,
            },
            Self {
                area: Bounds { t: y, ..area },
                target: Target {
                    pixels: below,
                    region: Bounds { t: y, ..region },
                    width,
                    state,
                    isolated,
                },
                samples: lower,
            },
        )
    }

    pub(super) fn draw(
        self,
        control: Option<&Control<'_>>,
        limit: usize,
        paint: impl Fn(Self, Option<&Control<'_>>) -> Result<()> + Sync,
    ) -> Result<()> {
        // Controlled calls retain serial callback order and cancellation.
        if control.is_some() {
            return paint(self, control);
        }
        let workers = bands::workers(limit.min(self.area.height() as usize));
        let mut own = self;
        let mut others = Vec::with_capacity(workers - 1);
        for n in (2..=workers).rev() {
            let split = own.area.b - own.area.height() / n as u32;
            let (first, last) = own.split(split);
            others.push(last);
            own = first;
        }
        bands::draw(own, others, |part| paint(part, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::surface::State;

    #[test]
    fn split_rows_keep_the_canvas_and_cache_strides_independent() {
        let area = Bounds {
            l: 8,
            t: 10,
            r: 20,
            b: 23,
        };
        let region = Bounds {
            l: 4,
            t: 7,
            r: 22,
            b: 27,
        };
        let state = State::default();
        for components in [1, 4] {
            let mut pixels = vec![[0; 4]; region.area()];
            let mut data = vec![0; components * area.area()];
            let target = Target {
                pixels: &mut pixels,
                region,
                width: 30,
                state: &state,
                isolated: true,
            };
            let band = Band {
                area,
                target,
                samples: Some(&mut data),
            };
            let (head, tail) = band.split(19);
            let (first, middle) = head.split(14);
            for mut stripe in [tail, first, middle] {
                let bytes = stripe.samples.take().unwrap();
                for y in stripe.area.rows() {
                    let (row, _) = stripe.target.row(stripe.area, y).unwrap();
                    row.fill([y as u8; 4]);
                    let start = stripe.area.index(area.l, y) * components;
                    bytes[start..start + row.len() * components].fill(y as u8);
                }
            }
            for y in region.rows() {
                for x in region.columns() {
                    let value = if area.contains(x, y) { y as u8 } else { 0 };
                    assert_eq!(pixels[region.index(x, y)], [value; 4]);
                }
            }
            for (y, bytes) in area
                .rows()
                .zip(data.chunks_exact(area.width() as usize * components))
            {
                assert!(bytes.iter().all(|&v| v == y as u8));
            }
        }
    }
}
