// SPDX-License-Identifier: MIT
//! Read a Flate image in bands. Keep two predictor rows and one output row
//! of sums, including for a partial last row or column.
use super::{Cow, Error, Header, Result, Samples, Source, Target, bad, check_cancelled};
use flate2::{Decompress, FlushDecompress, Status};
use hayro_syntax::object::Dict;

struct Input<'a> {
    bytes: &'a [u8],
    decoder: Decompress,
    complete: bool,
}
impl Input<'_> {
    fn fill(&mut self, buffer: &mut [u8]) -> Result<usize> {
        let mut used = 0;
        while used < buffer.len() && !self.complete {
            let prev = (self.decoder.total_in(), self.decoder.total_out());
            let state = self
                .decoder
                .decompress(
                    &self.bytes[prev.0 as usize..],
                    &mut buffer[used..],
                    FlushDecompress::None,
                )
                .map_err(|_| bad("Flate checksum or payload"))?;
            self.complete = state == Status::StreamEnd;
            let now = (self.decoder.total_in(), self.decoder.total_out());
            if prev == now && !self.complete {
                return Err(bad("truncated Flate payload"));
            }
            used += (now.1 - prev.1) as usize;
        }
        Ok(used)
    }
    fn finish(&mut self) -> Result<()> {
        let mut tail = [0u8; 2];
        let count = self.fill(&mut tail)?;
        if !self.complete
            || self.decoder.total_in() != self.bytes.len() as u64
            || !(count == 0 || count == 1 && tail[0] == b'\n')
        {
            return Err(bad("Flate sample length"));
        }
        Ok(())
    }
}
fn parameter(dict: Option<&Dict<'_>>, name: &[u8], fallback: u32) -> Result<u32> {
    let Some(dict) = dict.filter(|d| d.contains_key(name)) else {
        return Ok(fallback);
    };
    dict.get::<u32>(name)
        .ok_or_else(|| bad("predictor parameter"))
}
fn unfilter(kind: u8, row: &mut [u8], above: &[u8], components: usize) -> Result<()> {
    if kind == 0 {
        return Ok(());
    }
    for i in 0..row.len() {
        let left = if i >= components {
            row[i - components]
        } else {
            0
        };
        let top = above[i];
        let corner = if i >= components {
            above[i - components]
        } else {
            0
        };
        let predictor = match kind {
            1 => left,
            2 => top,
            3 => left.midpoint(top),
            4 => {
                let p = i32::from(left) + i32::from(top) - i32::from(corner);
                let [a, b, c] = [left, top, corner].map(|v| p.abs_diff(i32::from(v)));
                if a <= b && a <= c {
                    left
                } else if b <= c {
                    top
                } else {
                    corner
                }
            }
            _ => return Err(bad("PNG row predictor")),
        };
        row[i] = row[i].wrapping_add(predictor);
    }
    Ok(())
}

pub(super) fn read(
    src: &Source<'_, '_>,
    header: &Header,
    components: usize,
    target: &Target,
) -> Result<Samples<'static>> {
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
    let params = src.last_params();
    let get = |name: &[u8], default: u32| parameter(params.as_ref(), name, default);
    let predictor = get(b"Predictor", 1)?;
    if !matches!(predictor, 1 | 2 | 10..=15)
        || predictor != 1
            && (get(b"BitsPerComponent", 8)? != 8
                || get(b"Colors", 1)? != components as u32
                || get(b"Columns", 1)? != header.width)
    {
        return Err(bad("Flate predictor layout"));
    }
    let prefix = usize::from(predictor >= 10);
    let stride = width * components;
    let mut row = vec![0; stride + prefix];
    let mut prior = vec![0; stride + prefix];
    let mut sums = vec![0u32; columns * components];
    let mut out = Vec::with_capacity(columns * rows * components);
    let raw = src.stream.raw_data();
    let mut input = Input {
        bytes: &raw,
        decoder: Decompress::new(true),
        complete: false,
    };
    for y in 0..height {
        check_cancelled(src.control)?;
        if input.fill(&mut row)? != row.len() {
            return Err(bad("Flate row length"));
        }
        if predictor != 1 {
            let kind = if prefix == 1 { row[0] } else { 1 };
            unfilter(kind, &mut row[prefix..], &prior[prefix..], components)?;
        }
        for (block, sums) in row[prefix..]
            .chunks(step * components)
            .zip(sums.chunks_mut(components))
        {
            for pixel in block.chunks_exact(components) {
                for (sample, sum) in pixel.iter().zip(sums.iter_mut()) {
                    *sum += u32::from(*sample);
                }
            }
        }
        std::mem::swap(&mut row, &mut prior);
        if (y + 1).is_multiple_of(step) || y + 1 == height {
            for (x, colors) in sums.chunks(components).enumerate() {
                let area = (((y % step) + 1) * (width - x * step).min(step)) as u32;
                out.extend(colors.iter().map(|&v| ((v + area / 2) / area) as u8));
            }
            sums.fill(0);
        }
    }
    input.finish()?;
    Ok(Samples {
        data: Cow::Owned(out),
        width: columns as u32,
        height: rows as u32,
        bpc: 8,
        components,
        stride: columns * components,
    })
}

#[cfg(test)]
mod tests {
    use super::{Input, unfilter};
    use flate2::{Compression, Decompress, write::ZlibEncoder};
    use std::io::Write;

    #[test]
    fn scan_decoder_checks_terminator_after_last_complete_row() {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&[1, 2, 3, 4, 5, 6]).unwrap();
        let mut data = encoder.finish().unwrap();
        let valid = |bytes: &[u8]| {
            let mut input = Input {
                bytes,
                decoder: Decompress::new(true),
                complete: false,
            };
            let mut row = [0; 3];
            for expected in [[1, 2, 3], [4, 5, 6]] {
                if !matches!(input.fill(&mut row), Ok(3)) {
                    return false;
                }
                assert_eq!(row, expected);
            }
            input.finish().is_ok()
        };
        assert!(valid(&data));
        assert!(!valid(&data[..data.len() - 1]));
        *data.last_mut().unwrap() ^= 1;
        assert!(!valid(&data));
    }
    #[test]
    fn scan_png_filters_use_the_previous_unfiltered_row() {
        let above = [11, 28, 37, 99, 15, 18];
        let mut row = [5, 32, 47, 11, 2, 3];
        unfilter(2, &mut row, &above, 3).unwrap();
        assert_eq!(row, [16, 60, 84, 110, 17, 21]);
        let mut next = [0, 0, 0, 2, 3, 4];
        unfilter(4, &mut next, &row, 3).unwrap();
        assert_eq!(next, [16, 60, 84, 112, 20, 25]);
        assert!(unfilter(5, &mut next, &row, 3).is_err());
    }
}
