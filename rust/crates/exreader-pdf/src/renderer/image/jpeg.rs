// SPDX-License-Identifier: MIT
//! Bounded scanline reduction for oversized interleaved RGB JPEG images.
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
