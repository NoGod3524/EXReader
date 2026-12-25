// SPDX-License-Identifier: MIT
//! Common band accumulator for streaming Flate and baseline JPEG images.
//! Retain only the reduced samples and one scanline of integer sums.
use super::{Cow, Error, Header, Result, Samples, Target};

pub(super) struct Bands {
    width: usize,
    height: usize,
    components: usize,
    step: usize,
    sums: Vec<u32>,
    data: Vec<u8>,
}

impl Bands {
    pub(super) fn new(header: &Header, components: usize, target: &Target) -> Result<Self> {
        let width = header.width as usize;
        let height = header.height as usize;
        let preview = target.size.iter().all(|&v| v <= 1024.);
        let large = width * height > 32 * 1024 * 1024;
        if large && !preview && !target.tile {
            return Err(Error::limit("PDF image exceeds display or source limits"));
        }
        let mut step = 1usize;
        if large && target.tile && !preview {
            while width.div_ceil(step) * height.div_ceil(step) > 2048 * 2048 {
                step *= 2;
            }
        } else {
            while width.max(height) > 2048 * step {
                step *= 2;
            }
        }
        let (columns, rows) = (width.div_ceil(step), height.div_ceil(step));
        Ok(Self {
            width,
            height,
            components,
            step,
            sums: vec![0; columns * components],
            data: Vec::with_capacity(columns * rows * components),
        })
    }

    pub(super) fn push(&mut self, y: usize, row: &[u8]) {
        let (step, components) = (self.step, self.components);
        for (block, sums) in row
            .chunks(step * components)
            .zip(self.sums.chunks_mut(components))
        {
            for pixel in block.chunks_exact(components) {
                for (sample, sum) in pixel.iter().zip(sums.iter_mut()) {
                    *sum += u32::from(*sample);
                }
            }
        }
        if (y + 1).is_multiple_of(step) || y + 1 == self.height {
            for (x, colors) in self.sums.chunks(components).enumerate() {
                let area = (((y % step) + 1) * (self.width - x * step).min(step)) as u32;
                self.data
                    .extend(colors.iter().map(|&v| ((v + area / 2) / area) as u8));
            }
            self.sums.fill(0);
        }
    }
    pub(super) fn finish(self) -> Samples<'static> {
        Samples {
            data: Cow::Owned(self.data),
            width: self.width.div_ceil(self.step) as u32,
            height: self.height.div_ceil(self.step) as u32,
            bpc: 8,
            components: self.components,
            stride: self.sums.len(),
        }
    }
}
