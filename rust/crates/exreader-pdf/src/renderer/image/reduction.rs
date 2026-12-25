// SPDX-License-Identifier: MIT
//! Common band accumulator for streaming Flate and baseline JPEG images.
//! Retain only the reduced samples and one scanline of integer sums.
use super::{Cow, Error, Header, Result, Samples, Target};

/// Straight RGB of each 8-bit index, with alpha 0 for color-keyed entries and
/// 255 for all others.
pub(super) type Palette = [[u8; 4]; 256];

pub(super) struct Bands<'p> {
    width: usize,
    height: usize,
    /// Channels of a reduced pixel: 4 with a palette, else the source count.
    components: usize,
    step: usize,
    sums: Vec<u32>,
    data: Vec<u8>,
    palette: Option<&'p Palette>,
}

impl<'p> Bands<'p> {
    /// A palette converts one-component rows to RGBA before averaging, since
    /// indices are not intensities.
    pub(super) fn new(
        header: &Header,
        components: usize,
        target: &Target,
        palette: Option<&'p Palette>,
    ) -> Result<Self> {
        debug_assert!(palette.is_none() || components == 1);
        let components = if palette.is_some() { 4 } else { components };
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
            palette,
        })
    }

    pub(super) fn push(&mut self, y: usize, row: &[u8]) {
        if let Some(palette) = self.palette {
            return self.push_indexed(palette, y, row);
        }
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

    /// Average visible colors only and store coverage as alpha. The color of a
    /// keyed index must not bleed into a visible edge.
    fn push_indexed(&mut self, palette: &Palette, y: usize, row: &[u8]) {
        let step = self.step;
        let sums = self.sums.as_chunks_mut::<4>().0;
        for (block, sums) in row.chunks(step).zip(sums.iter_mut()) {
            for &index in block {
                let color = palette[usize::from(index)];
                if color[3] != 0 {
                    for (sum, sample) in sums.iter_mut().zip(&color[..3]) {
                        *sum += u32::from(*sample);
                    }
                    sums[3] += 1;
                }
            }
        }
        if (y + 1).is_multiple_of(step) || y + 1 == self.height {
            for (x, &mut [r, g, b, visible]) in sums.iter_mut().enumerate() {
                let area = (((y % step) + 1) * (self.width - x * step).min(step)) as u32;
                let mean = |v: u32| (v + visible / 2).checked_div(visible).unwrap_or(0) as u8;
                let coverage = ((255 * visible + area / 2) / area) as u8;
                self.data.extend([mean(r), mean(g), mean(b), coverage]);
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

#[cfg(test)]
mod tests {
    use super::super::{EvaluatedColor, RenderingIntent};
    use super::{Bands, Header, Target};

    #[test]
    fn palette_bands_average_visible_colors_and_keep_partial_edges() {
        let header = Header {
            width: 2049,
            height: 3,
            mask: false,
            bpc: Some(8),
            interpolate: false,
        };
        let target = Target {
            inks: false,
            gray: false,
            stencil: EvaluatedColor::from_rgb([0.; 3]),
            intent: RenderingIntent::RelativeColorimetric,
            uncolored: false,
            size: [4.; 2],
            matrix: [4., 0., 0., 4., 0., 0.],
            tile: false,
            reduce_masks: true,
        };
        let mut palette = [[0, 0, 0, 255]; 256];
        palette[0] = [255, 0, 0, 0];
        palette[1] = [10, 20, 30, 255];
        palette[2] = [21, 20, 31, 255];
        let mut bands = Bands::new(&header, 1, &target, Some(&palette)).unwrap();
        let mut rows = vec![[0u8; 2049]; 3];
        rows[0][..2].copy_from_slice(&[1, 2]);
        rows[2][2048] = 2;
        for (y, row) in rows.iter().enumerate() {
            bands.push(y, row);
        }
        let out = bands.finish();
        assert_eq!((out.width, out.height, out.components), (1025, 2, 4));
        // Half of the first 2x2 cell is keyed. Its red must not contribute.
        assert_eq!(out.data[..8], [16, 20, 31, 128, 0, 0, 0, 0]);
        // The last cell covers a single source sample.
        assert_eq!(out.data[out.data.len() - 4..], [21, 20, 31, 255]);
    }
}
