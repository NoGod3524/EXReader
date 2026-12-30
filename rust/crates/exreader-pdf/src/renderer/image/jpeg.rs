// SPDX-License-Identifier: MIT
//! RGB reconstruction and bounded scanline reduction for JPEG images.
//! Progressive and component-by-component input would cause the decoder
//! to retain every DCT block, so inspect the scan layout before decoding.
use super::{
    Cow, Error, Header, Limits, Result, Samples, Source, Target, bad, check_cancelled,
    reduction::Bands,
};
use crate::renderer::bands;
use zune_jpeg::{
    JpegDecoder, ScanlineReadStatus, ScanlineStatus,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

fn check_size(length: usize) -> Result<()> {
    if length > 32 * 1024 * 1024 {
        return Err(Error::limit("Encoded JPEG exceeds 32 MiB"));
    }
    Ok(())
}

/// The native image decoder enforces its byte limit only after the PDF
/// frame geometry, sample count and Adobe transform have been checked.
pub(super) fn check_frame(
    bytes: &[u8],
    header: &Header,
    components: usize,
    transform: Option<u32>,
) -> Result<()> {
    super::super::inline::frame_jpeg(
        bytes,
        Some(&super::super::inline::JpegFrame {
            width: header.width,
            height: header.height,
            components,
            transform,
        }),
    )?;
    check_size(bytes.len())
}

fn next_segment<'a>(tail: &mut &'a [u8]) -> Result<(u8, &'a [u8])> {
    let malformed = || bad("JPEG header");
    let mut bytes = tail.strip_prefix(&[255]).ok_or_else(malformed)?;
    while let Some(rest) = bytes.strip_prefix(&[255]) {
        bytes = rest;
    }
    let [marker, hi, lo, rest @ ..] = bytes else {
        return Err(malformed());
    };
    let len = usize::from(u16::from_be_bytes([*hi, *lo]))
        .checked_sub(2)
        .ok_or_else(malformed)?;
    let (data, next) = rest.split_at_checked(len).ok_or_else(malformed)?;
    *tail = next;
    Ok((*marker, data))
}

/// Progressive DC and AC must be separate scans. Only a DC scan may
/// interleave components. Recognize a malformed first scan before
/// applying the limit on buffered progressive decoding.
fn progressive_scan(data: &[u8], ids: [u8; 3]) -> bool {
    let [count, selectors @ .., first, last, shift] = data else {
        return false;
    };
    (1..=3).contains(count)
        && selectors.len() == 2 * usize::from(*count)
        && selectors
            .as_chunks::<2>()
            .0
            .iter()
            .all(|pair| ids.contains(&pair[0]) && pair[1] & !0x33 == 0)
        && first <= last
        && *last <= 63
        && (*last == 0 || *first != 0 && *count == 1)
        && *shift >> 4 <= 13
        && *shift & 15 <= 13
}

fn with_eoi(bytes: Cow<'_, [u8]>, missing_bits: usize) -> Result<Vec<u8>> {
    let keep = if bytes.ends_with(&[255, 0xd9]) {
        bytes.len() - 2
    } else {
        bytes.len() - usize::from(bytes.ends_with(&[255]))
    };
    let len = keep + missing_bits.div_ceil(8) + 2;
    check_size(len)?;
    let mut repaired = match bytes {
        Cow::Borrowed(data) => {
            let mut owned = Vec::with_capacity(len);
            owned.extend_from_slice(&data[..keep]);
            owned
        }
        Cow::Owned(mut data) => {
            data.truncate(keep);
            data.reserve_exact(len - keep);
            data
        }
    };
    repaired.resize(len - 2, 0);
    if !missing_bits.is_multiple_of(8) {
        // JPEG pads the last partial entropy byte with ones.
        repaired[len - 3] = 255 >> (missing_bits % 8);
    }
    repaired.extend_from_slice(&[255, 0xd9]);
    Ok(repaired)
}

fn scan<'a>(
    bytes: Cow<'a, [u8]>,
    header: &Header,
    transform: Option<u32>,
    native_reader: bool,
) -> Result<Cow<'a, [u8]>> {
    check_frame(&bytes, header, 3, transform)?;
    let malformed = || bad("JPEG header");
    let mut tail = &bytes[2..];
    let mut frame = None;
    loop {
        let (marker, data) = next_segment(&mut tail)?;
        match marker {
            0xc0 | 0xc2 if marker == 0xc0 || native_reader => {
                if frame.is_some()
                    || data.len() != 15
                    || data[0] != 8
                    || data[5] != 3
                    || u32::from(u16::from_be_bytes([data[1], data[2]])) != header.height
                    || u32::from(u16::from_be_bytes([data[3], data[4]])) != header.width
                {
                    return Err(malformed());
                }
                frame = Some((marker, [data[6], data[9], data[12]]));
            }
            0xda => {
                if let Some((0xc2, ids)) = frame {
                    if !progressive_scan(data, ids) {
                        return Err(malformed());
                    }
                    // Only one long edge may exceed the regular dimensions.
                    // MCU padding adds at most 31 pixels per side. Two sets
                    // of three i16 coefficient planes with a u64 mask per
                    // 8x8 block take 12.75 bytes per padded pixel. Reserve
                    // 16 including headroom for the decoder's row buffers.
                    let padded = (header.width as usize + 31) * (header.height as usize + 31);
                    if header.width.max(header.height) <= 8192
                        || padded > Limits::MAX_BITMAP_BYTES / 16
                    {
                        return Err(Error::limit("Progressive JPEG exceeds preview budget"));
                    }
                    super::super::inline::frame_jpeg(&bytes, None)?;
                    return Ok(bytes);
                }
                if frame.is_none() || data.len() != 10 || data[0] != 3 || data[7..] != [0, 63, 0] {
                    return Err(Error::limit(
                        "Oversized JPEG requires one interleaved baseline scan",
                    ));
                }
                break;
            }
            0xc4 | 0xdb | 0xdd | 0xe0..=0xef | 0xfe => {}
            0xc1..=0xcf => return Err(Error::limit("Oversized JPEG requires baseline coding")),
            _ => return Err(malformed()),
        }
    }
    if let Err(error) = super::super::inline::frame_jpeg(&bytes, None) {
        // Only a single entropy stream may lack part or all of the EOI.
        // Restoring the marker lets the strict decoder finish lookahead.
        // It still rejects any block that consumes bits past the marker.
        if !native_reader
            || tail.is_empty() && header.width.max(header.height) <= 8192
            || tail
                .windows(2)
                .any(|pair| pair[0] == 255 && !matches!(pair[1], 0 | 0xd0..=0xd7 | 255))
        {
            return Err(error);
        }
        return with_eoi(bytes, 0).map(Cow::Owned);
    }
    Ok(bytes)
}

pub(super) fn transform(src: &Source<'_, '_>) -> Result<Option<u32>> {
    let mut params = src
        .codec_params(1)
        .map_err(|_| bad("JPEG filter parameters"))?;
    super::super::inline::jpeg_transform(params.pop().flatten().as_ref())
}

/// Reconstruct Cb and Cr together. Each half-word holds a distinct
/// channel. The largest sum, 16 * 255 + 8, fits without a carry between
/// them. Keep the vertical 3:1 sum unrounded until the horizontal pass.
fn expand_420<const CHANNELS: usize, const DIRECT: bool>(
    bytes: &mut [u8],
    [width, height, top]: [usize; 3],
    cb: &[u8],
    cr: &[u8],
    control: Option<&exreader_core::error::Control<'_>>,
) -> Result<()> {
    let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
    let stride = width * CHANNELS;
    let rows = bytes.len() / stride;
    let mut row = vec![0u32; cw + 2];
    // Expand from the bottom. Only the top row overlaps its own luma,
    // so all other rows can read and write disjoint slices directly.
    let first = bytes[..width].to_vec();
    let pack = |luma, mix: u32| {
        let b = (mix >> 20) as u8;
        let r = (mix >> 4) as u8;
        let [red, green, blue] = if DIRECT {
            [luma, b, r]
        } else {
            rgb(luma, b, r)
        };
        let mut pixel = [0; CHANNELS];
        pixel.copy_from_slice(&[red, green, blue, 255][..CHANNELS]);
        pixel
    };
    for y in (0..rows).rev() {
        let global = top + y;
        if global.is_multiple_of(16) {
            check_cancelled(control)?;
        }
        let near = global / 2;
        let far = if global.is_multiple_of(2) {
            near.saturating_sub(1)
        } else {
            (near + 1).min(ch - 1)
        };
        // The expanded row below starts after both original luma rows.
        // Even rows share their near chroma with the row below, so only
        // the two far rows need to match. Odd rows swap near and far.
        let offset = y * width;
        if y + 1 < rows
            && bytes[offset..offset + width] == bytes[offset + width..offset + 2 * width]
        {
            let (a, b) = if global.is_multiple_of(2) {
                (far, (near + 1).min(ch - 1))
            } else {
                (near, far)
            };
            let same = |plane: &[u8]| plane[a * cw..(a + 1) * cw] == plane[b * cw..(b + 1) * cw];
            if same(cb) && same(cr) {
                let below = (y + 1) * stride;
                bytes.copy_within(below..below + stride, y * stride);
                continue;
            }
        }
        let chroma = |i: usize| {
            let start = i * cw;
            cb[start..start + cw]
                .iter()
                .zip(&cr[start..start + cw])
                .map(|(&b, &r)| (u32::from(b) << 16) | u32::from(r))
        };
        for (out, (a, b)) in row[1..=cw].iter_mut().zip(chroma(near).zip(chroma(far))) {
            *out = 3 * a + b;
        }
        // Extend the logical edge, never use the padding in the last block.
        row[0] = row[1];
        row[cw + 1] = row[cw];
        let (input, output) = bytes.split_at_mut(y * stride);
        let luma = if y == 0 {
            &first[..]
        } else {
            &input[offset..offset + width]
        };
        let pixels = output[..stride].as_chunks_mut::<CHANNELS>().0;
        let (blocks, tail) = pixels.as_chunks_mut::<8>();
        let (lumas, rest) = luma.as_chunks::<8>();
        for (i, (block, ys)) in blocks.iter_mut().zip(lumas).enumerate() {
            // Four chroma pairs plus the two neighbours. Test both
            // neighbours even on DC blocks: each end crosses a boundary.
            let chroma = row[4 * i..].first_chunk::<6>().unwrap();
            if chroma[0] == chroma[5] && *chroma == [chroma[0]; 6] {
                let mix = 4 * chroma[0] + 0x0008_0008;
                *block = if *ys == [ys[0]; 8] {
                    [pack(ys[0], mix); 8]
                } else {
                    ys.map(|v| pack(v, mix))
                };
            } else {
                // Keep interpolation independent of the RGB conversion so
                // the compiler can process all eight chroma pairs together.
                let mixed: [u32; 8] = std::array::from_fn(|x| {
                    let centre = 3 * chroma[x / 2 + 1] + 0x0008_0008;
                    centre + chroma[x / 2 + 2 * (x % 2)]
                });
                *block = std::array::from_fn(|i| pack(ys[i], mixed[i]));
            }
        }
        // A short final block may have an unpaired even pixel.
        for (i, (pixel, &v)) in tail.iter_mut().zip(rest).enumerate() {
            let x = blocks.len() * 8 + i;
            let centre = 3 * row[x / 2 + 1] + 0x0008_0008;
            *pixel = pack(v, centre + row[x / 2 + 2 * (x % 2)]);
        }
    }
    Ok(())
}

/// The native decoder uses 12 fractional bits and truncates the Cb
/// contribution to green to four fractional bits before the final sum.
pub(super) fn rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let y = (i32::from(y) << 12) + 2048;
    let cb = i32::from(cb) - 128;
    let cr = i32::from(cr) - 128;
    [
        y + 5743 * cr,
        y - 2925 * cr + ((-1410 * cb) & !255),
        y + 7258 * cb,
    ]
    .map(|v| (v >> 12).clamp(0, 255) as u8)
}

/// Four-component JPEGs are either unconverted CMYK or Adobe YCCK.
/// The PDF transform has already been checked against the markers before
/// SOF. The decoder also sees APP14 segments between SOF and the scan.
pub(super) fn ycck(
    src: &Source<'_, '_>,
    header: &Header,
    bytes: &[u8],
) -> Result<Option<Samples<'static>>> {
    let mut tail = &bytes[2..];
    let mut adobe = None;
    loop {
        let (marker, data) = next_segment(&mut tail)?;
        match marker {
            0xee if data.len() >= 12 && data.starts_with(b"Adobe\0") => adobe = Some(data[11]),
            0xda => break,
            _ => {}
        }
    }
    match adobe {
        None | Some(0) => return Ok(None),
        Some(2) => {}
        _ => return Err(bad("four-component JPEG Adobe transform")),
    }
    check_cancelled(src.control)?;
    let width = header.width as usize;
    let height = header.height as usize;
    let options = DecoderOptions::default()
        .set_max_width(width)
        .set_max_height(height)
        .jpeg_set_out_colorspace(ColorSpace::YCCK);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let mut samples = decoder.decode().map_err(|_| bad("JPEG YCCK samples"))?;
    if decoder.input_colorspace() != Some(ColorSpace::YCCK)
        || decoder.dimensions() != Some((width, height))
        || samples.len() != width * height * 4
    {
        return Err(bad("JPEG YCCK dimensions or components"));
    }
    // Keep K unchanged. PDF Decode, masks and ICC conversion must see
    // the same rounded, inverted C/M/Y bytes as the native decoder.
    for (y, row) in samples.chunks_exact_mut(width * 4).enumerate() {
        if y.is_multiple_of(64) {
            check_cancelled(src.control)?;
        }
        for sample in row.as_chunks_mut::<4>().0 {
            let [luma, cb, cr, k] = *sample;
            let [r, g, b] = rgb(luma, cb, cr);
            *sample = [255 - r, 255 - g, 255 - b, k];
        }
    }
    Ok(Some(Samples {
        data: std::borrow::Cow::Owned(samples),
        width: header.width,
        height: header.height,
        bpc: 8,
        components: 4,
        stride: width * 4,
    }))
}

/// Reconstruct the three interleaved component planes in their original
/// order. RGB component IDs override JFIF. Otherwise an Adobe transform of
/// zero selects RGB only in the absence of JFIF.
pub(super) fn rgb_420(
    src: &Source<'_, '_>,
    header: &Header,
    rgba: bool,
    encoded: &[u8],
    transform: Option<u32>,
) -> Result<Option<Samples<'static>>> {
    let width = header.width as usize;
    let height = header.height as usize;
    let Some(pixels) = width.checked_mul(height) else {
        return Ok(None);
    };
    if pixels == 0 || pixels > super::Limits::MAX_BITMAP_BYTES / 4 {
        return Ok(None);
    }
    check_cancelled(src.control)?;
    let opts = DecoderOptions::default()
        .set_max_width(width)
        .set_max_height(height)
        .set_strict_mode(true);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(encoded), opts);
    if decoder.decode_headers().is_err()
        || !matches!(
            decoder.input_colorspace(),
            Some(ColorSpace::YCbCr | ColorSpace::RGB)
        )
    {
        return Ok(None);
    }
    let input_rgb = decoder.input_colorspace() == Some(ColorSpace::RGB);
    let Some(layout) = decoder.raw_output().layout() else {
        return Ok(None);
    };
    let cw = width.div_ceil(2);
    let ch = height.div_ceil(2);
    if decoder.buffers_all_coefficients() != Some(false)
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
        // The general PDF decoder treats ColorTransform=0 as an override.
        // It also lets JFIF win over explicit R,G,B IDs. Only those two
        // cases need a different output choice for other sampling modes.
        let ids_rgb = decoder.raw_output().component_ids().as_deref() == Some(b"RGB");
        if input_rgb || !ids_rgb && transform != Some(0) {
            return Ok(None);
        }
        let output = if ids_rgb {
            ColorSpace::YCbCr
        } else {
            ColorSpace::RGB
        };
        decoder.set_options(opts.set_strict_mode(false).jpeg_set_out_colorspace(output));
        let data = decoder.decode().map_err(|_| bad("JPEG samples"))?;
        if decoder.dimensions() != Some((width, height)) || data.len() != pixels * 3 {
            return Err(bad("JPEG dimensions or component count"));
        }
        check_cancelled(src.control)?;
        return Ok(Some(Samples {
            data: std::borrow::Cow::Owned(data),
            width: header.width,
            height: header.height,
            bpc: 8,
            components: 3,
            stride: width * 3,
        }));
    }
    let mut raw = decoder.raw_output();
    // The converter needs one luma row and one packed chroma row per
    // worker. Keep their total under 128 KiB. Controlled calls retain
    // the original bottom-up cancellation order on the calling thread.
    let components = if rgba { 4 } else { 3 };
    let stride = width * components;
    let scratch = width + (cw + 2) * size_of::<u32>();
    let limit = (pixels / 262_144).min(128 * 1024 / scratch);
    let mut rows = height;
    if src.control.is_none() && limit >= 2 {
        let workers = bands::workers(limit);
        rows = height.div_ceil(workers).next_multiple_of(16).min(height);
    }
    let mut bytes = vec![0; pixels * components];
    let mut cb = vec![0; cw * ch];
    let mut cr = vec![0; cw * ch];
    let mut planes = [&mut bytes[..], &mut cb[..], &mut cr[..]];
    let direct = match super::dc::planes_420(src, header, encoded, &mut planes, stride, rows) {
        Ok(direct) => direct,
        Err(error) if error.status == super::Status::Cancelled => return Err(error),
        Err(_) => {
            // Unsupported scan syntax and out-of-range coefficients retain
            // the strict decoder's validation and its original fallback.
            let direct = input_rgb || raw.component_ids().as_deref() == Some(b"RGB");
            rows = height;
            let mut planes = [&mut bytes[..pixels], &mut cb[..], &mut cr[..]];
            if raw
                .decode_into_planes_strided(&mut planes, &[width, cw, cw])
                .is_err()
            {
                return Ok(None);
            }
            direct
        }
    };
    let expand = match (rgba, direct) {
        (true, false) => expand_420::<4, false>,
        (false, false) => expand_420::<3, false>,
        (true, true) => expand_420::<4, true>,
        (false, true) => expand_420::<3, true>,
    };
    if rows == height {
        expand(&mut bytes, [width, height, 0], &cb, &cr, src.control)?;
    } else {
        let mut parts = bytes.chunks_mut(rows * stride).enumerate();
        let first = parts.next().expect("nonempty JPEG");
        bands::draw(first, parts.collect(), |(i, part)| {
            expand(part, [width, height, i * rows], &cb, &cr, None)
        })?;
    }
    Ok(Some(Samples {
        data: std::borrow::Cow::Owned(bytes),
        width: header.width,
        height: header.height,
        bpc: 8,
        components,
        stride,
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
    let bytes = scan(bytes, header, transform, target.native_reader)?;
    match scanlines(src, header, target, &bytes) {
        Err(error)
            if target.native_reader
                && header.width.max(header.height) > 8192
                && error.status == super::Status::Format =>
        {
            // Retry once, only if a validated baseline scan actually ran
            // out of bits. Keep the original error for every other failure.
            let missing = match super::dc::missing_scan_bits(&bytes, header, src.control) {
                Ok(bits) => bits,
                Err(e) if e.status == super::Status::Cancelled => return Err(e),
                Err(_) => return Err(error),
            };
            scanlines(src, header, target, &with_eoi(bytes, missing)?)
        }
        result => result,
    }
}

fn scanlines(
    src: &Source<'_, '_>,
    header: &Header,
    target: &Target,
    bytes: &[u8],
) -> Result<Samples<'static>> {
    check_cancelled(src.control)?;
    let mut bands = Bands::new(header, 3, target, None)?;
    let stride = header.width as usize * 3;
    let opts = DecoderOptions::default()
        .set_max_width(header.width as usize)
        .set_max_height(header.height as usize)
        .set_strict_mode(true)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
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

#[cfg(test)]
mod tests {
    use super::{expand_420, rgb};

    #[test]
    fn pdf_frame_and_transform_checks_precede_the_inclusive_byte_limit() {
        use exreader_core::error::Status;
        let header = super::Header {
            width: 17,
            height: 17,
            mask: false,
            bpc: Some(8),
            interpolate: false,
        };
        // The preflight ends at SOF, so this tests the actual encoded
        // length without constructing another full-size PDF stream.
        let max = 32 * 1024 * 1024;
        let mut data = vec![0; max + 1];
        let sof = [
            255, 0xd8, 255, 0xc0, 0, 17, 8, 0, 17, 0, 17, 3, 1, 0x22, 0, 2, 0x11, 0, 3, 0x11, 0,
        ];
        data[..sof.len()].copy_from_slice(&sof);
        super::check_frame(&data[..max], &header, 3, None).unwrap();
        let short = super::Cow::Borrowed(&data[..max - 1]);
        assert_eq!(super::with_eoi(short, 0).unwrap_err().status, Status::Limit);
        data[max - 2..max].copy_from_slice(&[255, 0xd9]);
        let full = super::Cow::Borrowed(&data[..max]);
        assert_eq!(super::with_eoi(full, 1).unwrap_err().status, Status::Limit);
        let status = |data: &[u8], transform| {
            super::check_frame(data, &header, 3, transform)
                .unwrap_err()
                .status
        };
        assert_eq!(status(&data, None), Status::Limit);
        assert_eq!(status(&data, Some(0)), Status::Format);
        for (at, value) in [(5, 16), (6, 12), (8, 16), (10, 18), (11, 4)] {
            data[at] = value;
            assert_eq!(status(&data, None), Status::Format);
            data[at] = sof[at];
        }
    }

    /// A 4:2:0 chroma sample lies at the centre of four luma pixels. Combine
    /// both axes before rounding, using the same half-up rule for either
    /// column. At the sides extend the last logical sample, never DCT padding.
    fn chroma(plane: &[u8], width: usize, height: usize, x: usize, y: usize) -> u8 {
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
        ((3 * row(y / 2) + row(neighbour(y, height)) + 8) >> 4) as u8
    }

    fn check_expansion(width: usize, height: usize, ys: &[u8], cb: &[u8], cr: &[u8]) {
        let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
        let mut data = ys.to_vec();
        let mut rgba = ys.to_vec();
        data.resize(3 * width * height, 0);
        rgba.resize(4 * width * height, 0);
        expand_420::<3, false>(&mut data, [width, height, 0], cb, cr, None).unwrap();
        expand_420::<4, false>(&mut rgba, [width, height, 0], cb, cr, None).unwrap();
        for (i, pixel) in data.as_chunks::<3>().0.iter().enumerate() {
            let c = |p: &[u8]| chroma(p, cw, ch, i % width, i / width);
            assert_eq!(*pixel, rgb(ys[i], c(cb), c(cr)));
            assert_eq!(
                rgba.as_chunks::<4>().0[i],
                [pixel[0], pixel[1], pixel[2], 255]
            );
        }
    }

    #[test]
    fn green_rounding_uses_the_same_fixed_point_terms_in_dc_previews() {
        assert_eq!(rgb(128, 136, 129), [129, 124, 142]);
    }

    #[test]
    fn repeated_rows_match_scalar_for_each_chroma_phase_and_edge() {
        for width in [1usize, 2, 7, 8, 9, 16, 17, 35] {
            for height in [2usize, 3, 8, 9, 16, 17] {
                let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
                let pattern = |len: usize| {
                    (0..len)
                        .map(|x| 101 + (x * 13 % 43) as u8)
                        .collect::<Vec<_>>()
                };
                let mut ys = pattern(width).repeat(height);
                let plane = pattern(cw).repeat(ch);
                check_expansion(width, height, &ys, &plane, &plane);
                // For an A,B,A sequence, both rows with B as their near
                // sample have equal vertical sums. Crossing A,B does not.
                let mut varied = plane.clone();
                for row in (1..ch).step_by(3) {
                    varied[(row + 1) * cw - 1] += 41;
                }
                check_expansion(width, height, &ys, &varied, &plane);
                check_expansion(width, height, &ys, &plane, &varied);
                ys[width - 1] += 37;
                ys[width * height - 1] -= 27;
                check_expansion(width, height, &ys, &plane, &plane);
            }
        }
    }

    #[test]
    fn split_bands_keep_global_chroma_neighbours_and_local_duplicate_rows() {
        fn check<const N: usize, const DIRECT: bool>() {
            let (width, height) = (19usize, 49usize);
            let cw = width.div_ceil(2);
            let luma: Vec<_> = (0..width * height)
                .map(|i| (113 + i % width) as u8)
                .collect();
            let cb: Vec<u8> = (0..cw * height.div_ceil(2))
                .map(|i| {
                    if (i / (8 * cw)).is_multiple_of(2) {
                        113
                    } else {
                        146
                    }
                })
                .collect();
            let cr: Vec<_> = cb.iter().map(|v| 255 - v).collect();
            let mut whole = luma.clone();
            whole.resize(width * height * N, 0);
            expand_420::<N, DIRECT>(&mut whole, [width, height, 0], &cb, &cr, None).unwrap();
            for rows in [16, 32] {
                let mut split = vec![0; whole.len()];
                for (i, part) in split.chunks_mut(rows * width * N).enumerate() {
                    let start = i * rows * width;
                    let end = start + part.len() / N;
                    part[..end - start].copy_from_slice(&luma[start..end]);
                    expand_420::<N, DIRECT>(part, [width, height, i * rows], &cb, &cr, None)
                        .unwrap();
                }
                assert_eq!(split, whole);
            }
        }
        check::<3, false>();
        check::<4, false>();
        check::<3, true>();
        check::<4, true>();
    }

    #[test]
    fn repeated_rows_still_poll_for_cancellation() {
        use exreader_core::error::{Control, Status};
        use std::cell::Cell;

        let calls = Cell::new(0);
        let cancel = || {
            calls.set(calls.get() + 1);
            calls.get() == 2
        };
        let mut data = vec![0; 4 * 19 * 33];
        let plane = [128; 10 * 17];
        let error = expand_420::<4, false>(
            &mut data,
            [19, 33, 0],
            &plane,
            &plane,
            Some(&Control::with_cancel(&cancel)),
        )
        .unwrap_err();
        assert_eq!(error.status, Status::Cancelled);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn uniform_chroma_preserves_luma_and_channel_clipping_across_full_blocks() {
        let width = 257usize;
        let height = 3usize;
        let ys: Vec<_> = (0..width * height).map(|i| i as u8).collect();
        let samples = width.div_ceil(2) * height.div_ceil(2);
        for (b, r) in [(0, 255), (255, 0), (128, 128), (113, 150)] {
            check_expansion(width, height, &ys, &vec![b; samples], &vec![r; samples]);
        }
    }

    #[test]
    fn flat_luma_blocks_include_both_chroma_neighbours_and_partial_tails() {
        for width in 7usize..=33 {
            let cw = width.div_ceil(2);
            let mut ys = vec![147; width * 5];
            let mut cb = vec![113; cw * 3];
            let mut cr = vec![150; cw * 3];
            check_expansion(width, 5, &ys, &cb, &cr);
            ys[width * 4 - 1] -= 9;
            if cw > 4 {
                cb[cw + 4] += 52;
                cr[2 * cw + 3] -= 61;
            }
            check_expansion(width, 5, &ys, &cb, &cr);
        }
    }

    #[test]
    fn packed_chroma_matches_scalar_at_edges_and_odd_sizes() {
        for width in 1usize..=35 {
            for height in 1usize..=17 {
                let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
                let plane = |factor: usize| {
                    (0..cw * ch)
                        .map(|v| (v * factor + 255) as u8)
                        .collect::<Vec<_>>()
                };
                let ys: Vec<_> = (0..width * height).map(|i| (i * 137) as u8).collect();
                check_expansion(width, height, &ys, &plane(31), &plane(89));
            }
        }
    }
}
