// SPDX-License-Identifier: MIT

//! PNG and TIFF predictors shared by PDF stream editing and image filters.
//! Decoding in place keeps the input and output in the same allocation.

use exreader_core::error::{Control, Error, Result, check_cancelled};

pub(crate) fn undo(
    mut data: Vec<u8>,
    parameter: impl Fn(&[u8], i64) -> Result<i64>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    let predictor = parameter(b"Predictor", 1)?;
    if predictor == 1 {
        return Ok(data);
    }
    let colors = parameter(b"Colors", 1)?;
    let bits = parameter(b"BitsPerComponent", 8)?;
    let columns = parameter(b"Columns", 1)?;
    if !matches!(predictor, 2 | 10..=15)
        || !(1..=32).contains(&colors)
        || !matches!(bits, 1 | 2 | 4 | 8 | 16)
        || !(1..=1_048_576).contains(&columns)
    {
        return Err(Error::format("Invalid PDF predictor parameters"));
    }
    let (colors, bits, columns) = (colors as usize, bits as usize, columns as usize);
    let samples = columns * colors;
    let row = (samples * bits).div_ceil(8);
    if predictor == 2 {
        if !data.len().is_multiple_of(row) {
            return Err(Error::format("Truncated PDF TIFF predictor row"));
        }
        for (y, line) in data.chunks_exact_mut(row).enumerate() {
            if y.is_multiple_of(256) || row > 256 {
                check_cancelled(control)?;
            }
            match bits {
                8 => {
                    for i in colors..samples {
                        line[i] = line[i].wrapping_add(line[i - colors]);
                    }
                }
                16 => {
                    for i in colors..samples {
                        let x = i * 2;
                        let prev = x - colors * 2;
                        let delta = u16::from_be_bytes([line[x], line[x + 1]]);
                        let left = u16::from_be_bytes([line[prev], line[prev + 1]]);
                        line[x..x + 2].copy_from_slice(&delta.wrapping_add(left).to_be_bytes());
                    }
                }
                _ => {
                    // Packed MSB-first samples. Preserve any padding at the end of the row.
                    let mask = (1u8 << bits) - 1;
                    for i in colors..samples {
                        let x = i * bits;
                        let prev = x - colors * bits;
                        let shift = 8 - bits - x % 8;
                        let left = line[prev / 8] >> (8 - bits - prev % 8);
                        let sum = (line[x / 8] >> shift).wrapping_add(left) & mask;
                        line[x / 8] = (line[x / 8] & !(mask << shift)) | (sum << shift);
                    }
                }
            }
        }
        return Ok(data);
    }

    let pixel = (colors * bits).div_ceil(8);
    if !data.len().is_multiple_of(row + 1) {
        return Err(Error::format("Truncated PDF PNG predictor row"));
    }
    let rows = data.len() / (row + 1);
    for y in 0..rows {
        if y.is_multiple_of(256) || row > 256 {
            check_cancelled(control)?;
        }
        let src = y * (row + 1);
        let filter = data[src];
        for x in 0..row {
            let dst = y * row + x;
            let left = if x >= pixel { data[dst - pixel] } else { 0 };
            let up = if y > 0 { data[dst - row] } else { 0 };
            let pred = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => u8::midpoint(left, up),
                4 => {
                    let upper_left = if x >= pixel && y > 0 {
                        data[dst - row - pixel]
                    } else {
                        0
                    };
                    paeth(left, up, upper_left)
                }
                _ => return Err(Error::format("Invalid PDF PNG predictor row filter")),
            };
            data[dst] = data[src + 1 + x].wrapping_add(pred);
        }
    }
    data.truncate(rows * row);
    Ok(data)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (i32::from(a), i32::from(b), i32::from(c));
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(
        data: &[u8],
        predictor: i64,
        colors: i64,
        bits: i64,
        columns: i64,
    ) -> Result<Vec<u8>> {
        undo(
            data.to_vec(),
            |key, _| {
                Ok(match key {
                    b"Predictor" => predictor,
                    b"Colors" => colors,
                    b"BitsPerComponent" => bits,
                    b"Columns" => columns,
                    _ => unreachable!(),
                })
            },
            None,
        )
    }

    #[test]
    fn tiff_samples_wrap_independently_and_preserve_padding() {
        assert_eq!(decode(&[0b1010_0111], 2, 1, 1, 5).unwrap(), [0b1100_0111]);
        assert_eq!(decode(&[0b0110_1111], 2, 1, 2, 3).unwrap(), [0b0111_1011]);
        assert_eq!(
            decode(&[0xf1, 0x32, 0xfe, 0x24], 2, 2, 4, 2).unwrap(),
            [0xf1, 0x23, 0xfe, 0x12]
        );
        assert_eq!(decode(&[255, 2, 3, 4], 2, 2, 8, 2).unwrap(), [255, 2, 2, 6]);
        assert_eq!(
            decode(&[255, 254, 0, 3], 2, 1, 16, 2).unwrap(),
            [255, 254, 0, 1]
        );
    }

    #[test]
    fn png_filters_use_the_prior_decoded_row() {
        let rows = [0, 1, 2, 1, 2, 3, 2, 4, 5, 3, 0, 0, 4, 0, 1];
        assert_eq!(
            decode(&rows, 15, 1, 8, 2).unwrap(),
            [1, 2, 2, 5, 6, 10, 3, 6, 3, 7]
        );
    }

    #[test]
    fn invalid_parameters_and_partial_rows_are_rejected_before_indexing() {
        for (predictor, colors, bits, columns) in [
            (2, 1, 16, 1),
            (12, 1, 1, 2),
            (2, 0, 8, 1),
            (2, 33, 8, 1),
            (2, 1, 3, 1),
            (2, 1, 8, i64::MAX),
        ] {
            assert!(decode(&[0], predictor, colors, bits, columns).is_err());
        }
        assert!(decode(&[5, 0], 15, 1, 8, 1).is_err());
    }
}
