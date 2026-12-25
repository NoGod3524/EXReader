// SPDX-License-Identifier: MIT
//! RGB reconstruction and bounded scanline reduction for JPEG images.
//! Progressive and component-by-component input would cause the decoder
//! to retain every DCT block, so inspect the scan layout before decoding.
use super::{
    Error, Header, Result, Samples, Source, Target, bad, check_cancelled, reduction::Bands,
};
use zune_jpeg::{
    JpegDecoder, ScanlineReadStatus, ScanlineStatus,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

fn validate(bytes: &[u8], header: &Header, transform: Option<u32>) -> Result<()> {
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(Error::limit("Encoded JPEG exceeds 32 MiB"));
    }
    let malformed = || bad("JPEG header");
    let mut tail = bytes.strip_prefix(&[255, 216]).ok_or_else(malformed)?;
    let mut adobe = None;
    let mut frame = false;
    loop {
        tail = tail.strip_prefix(&[255]).ok_or_else(malformed)?;
        while let Some(rest) = tail.strip_prefix(&[255]) {
            tail = rest;
        }
        let [marker, hi, lo, rest @ ..] = tail else {
            return Err(malformed());
        };
        let len = usize::from(u16::from_be_bytes([*hi, *lo]))
            .checked_sub(2)
            .ok_or_else(malformed)?;
        let (data, next) = rest.split_at_checked(len).ok_or_else(malformed)?;
        match marker {
            0xc0 => {
                if frame
                    || data.len() != 15
                    || data[0] != 8
                    || data[5] != 3
                    || u32::from(u16::from_be_bytes([data[1], data[2]])) != header.height
                    || u32::from(u16::from_be_bytes([data[3], data[4]])) != header.width
                {
                    return Err(malformed());
                }
                frame = true;
            }
            0xda => {
                if !frame || data.len() != 10 || data[0] != 3 || data[7..] != [0, 63, 0] {
                    return Err(Error::limit(
                        "Oversized JPEG requires one interleaved baseline scan",
                    ));
                }
                break;
            }
            0xee if data.starts_with(b"Adobe") => {
                adobe = Some(u32::from(*data.get(11).ok_or_else(malformed)?));
            }
            0xc4 | 0xdb | 0xdd | 0xe0..=0xef | 0xfe => {}
            0xc1..=0xcf => return Err(Error::limit("Oversized JPEG requires baseline coding")),
            _ => return Err(malformed()),
        }
        tail = next;
    }
    if transform.is_some_and(|v| v > 1 || Some(v) != adobe) {
        return Err(bad("JPEG ColorTransform"));
    }
    super::super::inline::frame_jpeg(bytes, None)?;
    Ok(())
}

pub(super) fn transform(src: &Source<'_, '_>) -> Result<Option<u32>> {
    src.last_params()
        .filter(|d| d.contains_key(b"ColorTransform"))
        .map(|d| {
            d.get::<u32>(b"ColorTransform")
                .ok_or_else(|| bad("JPEG ColorTransform"))
        })
        .transpose()
}

/// A 4:2:0 chroma sample lies at the centre of four luma pixels. Combine
/// both axes before rounding, using the same half-up rule for either
/// column. At the sides extend the last logical sample, never DCT padding.
fn chroma(plane: &[u8], width: usize, height: usize, x: usize, y: usize) -> i32 {
    let neighbour = |v: usize, n: usize| {
        if v.is_multiple_of(2) {
            (v / 2).saturating_sub(1)
        } else {
            (v / 2 + 1).min(n - 1)
        }
    };
    let other_x = neighbour(x, width);
    let row = |v: usize| {
        let start = v * width;
        3 * i32::from(plane[start + x / 2]) + i32::from(plane[start + other_x])
    };
    ((3 * row(y / 2) + row(neighbour(y, height)) + 8) >> 4) - 128
}

/// The native decoder uses 12 fractional bits and truncates the Cb
/// contribution to green to four fractional bits before the final sum.
fn rgb(y: u8, cb: i32, cr: i32) -> [u8; 3] {
    let y = (i32::from(y) << 12) + 2048;
    [
        y + 5743 * cr,
        y - 2925 * cr + ((-1410 * cb) & !255),
        y + 7258 * cb,
    ]
    .map(|v| (v >> 12).clamp(0, 255) as u8)
}

/// Use the decoder's unexpanded component planes only for interleaved
/// YCbCr. Progressive, direct RGB and explicitly untransformed streams
/// retain their normal decoder and error handling.
pub(super) fn rgb_420(src: &Source<'_, '_>, header: &Header) -> Result<Option<Samples<'static>>> {
    let width = header.width as usize;
    let height = header.height as usize;
    let Some(pixels) = width.checked_mul(height) else {
        return Ok(None);
    };
    if pixels == 0
        || pixels > super::Limits::MAX_BITMAP_BYTES / 4
        || !matches!(transform(src), Ok(None | Some(1)))
    {
        return Ok(None);
    }
    check_cancelled(src.control)?;
    let encoded = src.stream.raw_data();
    let opts = DecoderOptions::default()
        .set_max_width(width)
        .set_max_height(height)
        .set_strict_mode(true);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(encoded.as_ref()), opts);
    if decoder.decode_headers().is_err()
        || decoder.input_colorspace() != Some(ColorSpace::YCbCr)
        || decoder.buffers_all_coefficients() != Some(false)
    {
        return Ok(None);
    }
    let mut raw = decoder.raw_output();
    let Some(layout) = raw.layout() else {
        return Ok(None);
    };
    let cw = width.div_ceil(2);
    let ch = height.div_ceil(2);
    if raw.component_ids().as_deref() != Some(&[1, 2, 3])
        || layout[..3]
            .iter()
            .zip([(width, height, 2), (cw, ch, 1), (cw, ch, 1)])
            .any(|(plane, (w, h, factor))| {
                plane.width != w
                    || plane.height != h
                    || plane.horizontal_sampling_factor != factor
                    || plane.vertical_sampling_factor != factor
            })
    {
        return Ok(None);
    }
    // Decode Y into the start of the eventual RGB buffer. Expanding it
    // backwards leaves only two quarter-resolution planes as scratch.
    let mut bytes = vec![0; pixels * 3];
    let mut cb = vec![0; cw * ch];
    let mut cr = vec![0; cw * ch];
    let mut planes = [&mut bytes[..pixels], &mut cb[..], &mut cr[..]];
    if let Err(error) = super::dc::planes_420(src, header, &encoded, &mut planes) {
        if error.status == super::Status::Cancelled {
            return Err(error);
        }
        // Unsupported scan syntax and out-of-range coefficients retain
        // the strict decoder's validation and its original fallback.
        if raw
            .decode_into_planes_strided(&mut planes, &[width, cw, cw])
            .is_err()
        {
            return Ok(None);
        }
    }
    for y in (0..height).rev() {
        if y.is_multiple_of(16) {
            check_cancelled(src.control)?;
        }
        for x in (0..width).rev() {
            let i = y * width + x;
            let pixel = rgb(
                bytes[i],
                chroma(&cb, cw, ch, x, y),
                chroma(&cr, cw, ch, x, y),
            );
            bytes[3 * i..3 * i + 3].copy_from_slice(&pixel);
        }
    }
    Ok(Some(Samples {
        data: std::borrow::Cow::Owned(bytes),
        width: header.width,
        height: header.height,
        bpc: 8,
        components: 3,
        stride: width * 3,
    }))
}

pub(super) fn read(
    src: &Source<'_, '_>,
    header: &Header,
    target: &Target,
) -> Result<Samples<'static>> {
    let bytes = src.stream.raw_data();
    let transform = transform(src)?;
    check_cancelled(src.control)?;
    validate(&bytes, header, transform)?;
    let mut bands = Bands::new(header, 3, target, None)?;
    let stride = header.width as usize * 3;
    let opts = DecoderOptions::default()
        .set_max_width(header.width as usize)
        .set_max_height(header.height as usize)
        .set_strict_mode(true)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes.as_ref()), opts);
    let mut rows = decoder.scanline_output();
    if !matches!(rows.start(), Ok(ScanlineStatus::Ready))
        || rows.output_row_bytes() != Some(stride)
        || rows.output_height() != Some(header.height as usize)
    {
        return Err(bad("JPEG dimensions"));
    }
    let mut row = vec![0; stride];
    for y in 0..header.height as usize {
        check_cancelled(src.control)?;
        if !matches!(
            rows.read_scanlines(&mut row, stride),
            Ok(ScanlineReadStatus::RowsProcessed { rows: 1 })
        ) {
            return Err(bad("JPEG scanline"));
        }
        bands.push(y, &row);
    }
    if !matches!(rows.finish(), Ok(ScanlineStatus::Complete)) {
        return Err(bad("JPEG ending"));
    }
    Ok(bands.finish())
}
