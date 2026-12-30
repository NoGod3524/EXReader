// SPDX-License-Identifier: MIT
//! Common band accumulator for streaming Flate and baseline JPEG images.
//! Retain only the reduced samples and one scanline of integer sums.
use super::{Cow, Error, Header, Result, Samples, Target};

/// Straight RGB of each 8-bit index, with alpha 0 for color-keyed entries and
/// 255 for all others.
pub(super) type Palette = [[u8; 4]; 256];

enum Accumulator {
    Direct(Vec<u32>),
    Indexed {
        lookup: Box<[u64; 256]>,
        sums: Vec<u64>,
    },
}

pub(super) struct Bands {
    width: usize,
    height: usize,
    /// Channels of a reduced pixel: 4 with a palette, else the source count.
    components: usize,
    step: usize,
    accumulator: Accumulator,
    data: Vec<u8>,
}

impl Bands {
    /// A palette converts one-component rows to RGBA before averaging, since
    /// indices are not intensities.
    pub(super) fn new(
        header: &Header,
        components: usize,
        target: &Target,
        palette: Option<&Palette>,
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
        let accumulator = if let Some(palette) = palette {
            // At most 16,384 samples per side means step <= 8. Thus even
            // 64 opaque white pixels sum to 16,320 per channel, with no
            // carry into the next 16-bit lane. Keyed pixels add nothing.
            debug_assert!(step <= 8);
            let lookup = Box::new(palette.map(|[r, g, b, alpha]| {
                if alpha == 0 {
                    0
                } else {
                    u64::from(r) | u64::from(g) << 16 | u64::from(b) << 32 | 1 << 48
                }
            }));
            Accumulator::Indexed {
                lookup,
                sums: vec![0; columns],
            }
        } else {
            Accumulator::Direct(vec![0; columns * components])
        };
        Ok(Self {
            width,
            height,
            components,
            step,
            accumulator,
            data: Vec::with_capacity(columns * rows * components),
        })
    }

    pub(super) fn push(&mut self, y: usize, row: &[u8]) {
        let (step, components) = (self.step, self.components);
        let sums = match &mut self.accumulator {
            Accumulator::Indexed { lookup, sums } => {
                for (block, sum) in row.chunks(step).zip(sums.iter_mut()) {
                    for &index in block {
                        *sum += lookup[usize::from(index)];
                    }
                }
                if (y + 1).is_multiple_of(step) || y + 1 == self.height {
                    for (x, packed) in sums.iter_mut().enumerate() {
                        let total = std::mem::take(packed);
                        let visible = (total >> 48) as u32;
                        let area = (((y % step) + 1) * (self.width - x * step).min(step)) as u32;
                        let mean = |lane: u16| {
                            (u32::from(lane) + visible / 2)
                                .checked_div(visible)
                                .unwrap_or(0) as u8
                        };
                        let coverage = ((255 * visible + area / 2) / area) as u8;
                        self.data.extend([
                            mean(total as u16),
                            mean((total >> 16) as u16),
                            mean((total >> 32) as u16),
                            coverage,
                        ]);
                    }
                }
                return;
            }
            Accumulator::Direct(sums) => sums,
        };
        for (block, sums) in row
            .chunks(step * components)
            .zip(sums.chunks_mut(components))
        {
            for pixel in block.chunks_exact(components) {
                for (sample, sum) in pixel.iter().zip(sums.iter_mut()) {
                    *sum += u32::from(*sample);
                }
            }
        }
        if (y + 1).is_multiple_of(step) || y + 1 == self.height {
            for (x, colors) in sums.chunks(components).enumerate() {
                let area = (((y % step) + 1) * (self.width - x * step).min(step)) as u32;
                self.data
                    .extend(colors.iter().map(|&v| ((v + area / 2) / area) as u8));
            }
            sums.fill(0);
        }
    }

    pub(super) fn finish(self) -> Samples<'static> {
        Samples {
            data: Cow::Owned(self.data),
            width: self.width.div_ceil(self.step) as u32,
            height: self.height.div_ceil(self.step) as u32,
            bpc: 8,
            components: self.components,
            stride: self.width.div_ceil(self.step) * self.components,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{EvaluatedColor, RenderingIntent};
    use super::{Bands, Header, Target};

    fn preview() -> Target {
        Target {
            inks: false,
            gray: false,
            stencil: EvaluatedColor::from_rgb([0.; 3]),
            intent: RenderingIntent::RelativeColorimetric,
            uncolored: false,
            size: [4.; 2],
            matrix: [4., 0., 0., 4., 0., 0.],
            tile: false,
            native_reader: false,
            display_preview: true,
            reduce_masks: true,
        }
    }

    #[test]
    fn packed_palette_sums_match_scalar_at_maximum_band_width() {
        let header = Header {
            width: 16_383,
            height: 9,
            mask: false,
            bpc: Some(8),
            interpolate: false,
        };
        let palette = std::array::from_fn(|i| {
            let n = i as u8;
            if n == 255 {
                [255; 4]
            } else {
                [
                    n,
                    n.reverse_bits(),
                    !n,
                    if n.is_multiple_of(5) { 0 } else { 255 },
                ]
            }
        });
        let width = header.width as usize;
        let mut bands = Bands::new(&header, 1, &preview(), Some(&palette)).unwrap();
        let mut image = (0..width * 9).map(|n| n as u8).collect::<Vec<_>>();
        for (y, row) in image.chunks_mut(width).enumerate() {
            row[..8].fill(255);
            row[8..16].fill(0);
            bands.push(y, row);
        }
        let result = bands.finish();
        assert_eq!(
            (result.width, result.height, result.stride),
            (2048, 2, 8192)
        );
        let mut expected = Vec::new();
        for rows in image.chunks(width * 8) {
            for x in (0..width).step_by(8) {
                let mut visible = 0u32;
                let mut totals = [0u32; 3];
                let mut area = 0;
                for row in rows.chunks(width) {
                    for &index in &row[x..(x + 8).min(width)] {
                        area += 1;
                        let color = palette[usize::from(index)];
                        if color[3] != 0 {
                            visible += 1;
                            for (sum, sample) in totals.iter_mut().zip(color) {
                                *sum += u32::from(sample);
                            }
                        }
                    }
                }
                expected.extend(totals.map(|v| ((v + visible / 2) / visible.max(1)) as u8));
                expected.push(((255 * visible + area / 2) / area) as u8);
            }
        }
        assert_eq!(result.data.as_ref(), expected);
    }

    #[test]
    fn palette_bands_average_visible_colors_and_keep_partial_edges() {
        let header = Header {
            width: 2049,
            height: 3,
            mask: false,
            bpc: Some(8),
            interpolate: false,
        };
        let target = preview();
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
