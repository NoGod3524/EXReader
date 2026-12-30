// SPDX-License-Identifier: MIT
//! Exact-coverage reduction of packed one-bit scans. Rows stay packed,
//! including the unused low bits in the final byte.
use super::{
    Bitmap, CcittParams, Control, Cow, Error, Filter, Header, ImageDecodeParams, Result, Samples,
    Source, Target, bad, check_cancelled, validate_jbig2,
};

pub(super) fn placement(
    src: &Source<'_, '_>,
    header: &Header,
    target: &Target,
) -> Result<([u32; 2], Option<[f64; 6]>)> {
    let ([w, h], matrix) = grid(target.matrix);
    if !target.reduce_masks
        || src.inline
        || header.interpolate
        || header.bpc.unwrap_or(u32::from(header.mask)) != 1
        || src.get(b"Mask", b"").is_some()
        || src.get(b"SMask", b"").is_some()
        || !(1..=1024).contains(&w)
        || !(1..=1024).contains(&h)
        || 2 * header.width < 3 * w
        || 2 * header.height < 3 * h
    {
        return Err(Error::limit("Oversized scan requires a bilevel preview"));
    }
    Ok(([w, h], matrix))
}

pub(super) fn samples<'s>(src: &Source<'s, '_>, header: &Header) -> Result<Samples<'s>> {
    match src.stream.filters().as_slice() {
        [Filter::FlateDecode] => super::flate::packed(src, header),
        [Filter::CcittFaxDecode] => {
            let params = CcittParams::from_dict(src.last_params().as_ref())?;
            if params.columns != header.width || params.rows != 0 && params.rows != header.height {
                return Err(bad("CCITT preview dimensions"));
            }
            Ok(src
                .samples(header, Some(1), Some(1), super::SampleMode::Components)?
                .0)
        }
        [Filter::Jbig2Decode] => {
            validate_jbig2(&src.stream.raw_data(), header, src.control, true)?;
            // The codec's indexed output mode returns one packed PDF bit
            // per pixel and preserves the scan's byte-aligned row padding.
            let decoded = src
                .stream
                .decoded_image(&ImageDecodeParams {
                    is_indexed: true,
                    bpc: Some(1),
                    num_components: Some(1),
                    target_dimension: None,
                    width: header.width,
                    height: header.height,
                })
                .map_err(|_| bad("JBIG2 scan"))?;
            let stride = (header.width as usize).div_ceil(8);
            if decoded.data.len() != stride * header.height as usize
                || decoded.image_data.is_some_and(|v| {
                    v.width != header.width
                        || v.height != header.height
                        || v.bits_per_component != 1
                })
            {
                return Err(bad("packed JBIG2 dimensions"));
            }
            check_cancelled(src.control)?;
            Ok(Samples {
                data: Cow::Owned(decoded.data.into_owned()),
                width: header.width,
                height: header.height,
                bpc: 1,
                components: 1,
                stride,
            })
        }
        _ => Err(Error::limit("Unsupported packed image filter")),
    }
}

/// Align both endpoints in device space. Rounding a length alone can
/// change the last column when a reflected or rotated scan starts between
/// pixels. Oblique images retain their exact affine placement.
pub(super) fn grid(matrix: [f64; 6]) -> ([u32; 2], Option<[f64; 6]>) {
    let [a, b, c, d, tx, ty] = matrix;
    if (b == 0. && c == 0.) || (a == 0. && d == 0.) {
        let snap = |v: f64| (v + 0.5).floor();
        let (left, top) = (snap(tx), snap(ty));
        let placed = [
            snap(tx + a) - left,
            snap(ty + b) - top,
            snap(tx + c) - left,
            snap(ty + d) - top,
            left,
            top,
        ];
        (
            [
                placed[0].hypot(placed[1]) as u32,
                placed[2].hypot(placed[3]) as u32,
            ],
            Some(placed),
        )
    } else {
        ([a.hypot(b).round() as u32, c.hypot(d).round() as u32], None)
    }
}

/// Count covered sample units in a prefix ending at a fractional position.
fn prefix(row: &[u8], totals: &[u32], end: u32, scale: u32) -> u32 {
    let bit = end / scale;
    let index = (bit / 8) as usize;
    let byte = u32::from(row.get(index).copied().unwrap_or(0));
    let complete = byte >> (8 - bit % 8);
    let tail = (byte >> (7 - bit % 8)) & 1;
    (totals[index] + complete.count_ones()) * scale + tail * (end % scale)
}

pub(super) fn render(
    samples: &Samples<'_>,
    [w, h]: [u32; 2],
    palette: [[u8; 3]; 2],
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    let (sw, sh) = (samples.width, samples.height);
    if samples.bpc != 1 || samples.components != 1 || samples.stride != (sw as usize).div_ceil(8) {
        return Err(Error::format("Invalid packed scan row layout"));
    }
    let area = u64::from(sw) * u64::from(sh);
    let mut totals = vec![0u32; samples.stride + 1];
    let mut spans = vec![0u32; w as usize];
    let mut sums = vec![0u32; w as usize];
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    let mut last = None;
    let mut remaining = sh;
    for (y, row) in samples
        .data
        .chunks_exact(samples.stride)
        .take(sh as usize)
        .enumerate()
    {
        if y.is_multiple_of(32) {
            check_cancelled(control)?;
        }
        if last != Some(row) {
            for (i, b) in row.iter().enumerate() {
                totals[i + 1] = totals[i] + b.count_ones();
            }
            let mut prev = 0;
            for (x, span) in spans.iter_mut().enumerate() {
                let next = prefix(row, &totals, (x as u32 + 1) * sw, w);
                *span = next - prev;
                prev = next;
            }
            last = Some(row);
        }
        let mut weight = h;
        while weight > 0 {
            let take = weight.min(remaining);
            for (sum, span) in sums.iter_mut().zip(&spans) {
                *sum += span * take;
            }
            remaining -= take;
            weight -= take;
            if remaining == 0 {
                for &count in &sums {
                    let t = ((u64::from(count) * 255 + area / 2) / area) as u32;
                    for (lo, hi) in palette[0].into_iter().zip(palette[1]) {
                        out.push(
                            ((u32::from(lo) * (255 - t) + u32::from(hi) * t + 127) / 255) as u8,
                        );
                    }
                    out.push(255);
                }
                sums.fill(0);
                remaining = sh;
            }
        }
    }
    Bitmap::from_raw(w, h, w * 4, 4, out)
}
