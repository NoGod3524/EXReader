// SPDX-License-Identifier: MIT
//! Baseline JPEG scans. Previews and scan validation discard AC amplitudes,
//! while full-resolution decoding retains one block at a time.
use super::{Cow, Error, Header, Result, Samples, Source, bad, check_cancelled};

fn invalid() -> Error {
    bad("JPEG coefficient stream")
}
fn unsupported() -> Error {
    Error::limit("JPEG preview requires baseline gray or 4:2:0")
}

#[derive(Default)]
struct Huffman<'a> {
    lengths: &'a [u8],
    symbols: &'a [u8],
    prefix: Vec<[u8; 2]>,
}

impl Huffman<'_> {
    /// The first canonical code consists entirely of zero bits.
    fn zero_width(&self) -> Option<usize> {
        if self.symbols.first() != Some(&0) {
            return None;
        }
        self.lengths.iter().position(|&n| n != 0).map(|i| i + 1)
    }

    /// Canonical codes up to eight bits occupy a contiguous prefix of
    /// the byte range. Build at most 512 bytes per table, only after
    /// parsing all definitions (a JPEG can redefine tables before SOS).
    fn prepare(&mut self) {
        if self.symbols.is_empty() {
            return;
        }
        let mut prefix = Vec::with_capacity(256);
        let mut symbols = self.symbols.iter();
        for (i, &count) in self.lengths.iter().take(8).enumerate() {
            let width = i + 1;
            for &value in symbols.by_ref().take(usize::from(count)) {
                prefix.extend(std::iter::repeat_n([width as u8, value], 1 << (8 - width)));
            }
        }
        self.prefix = prefix;
    }

    #[inline]
    fn symbol(&self, bits: &mut Bits<'_>) -> Result<u8> {
        // take() leaves at most seven bits. Peek without advancing: a
        // short code may end before a restart marker or the end of scan.
        if let Some(&next) = bits.input.first() {
            let next = if next == 255 && bits.fill_eoi && bits.input.get(1) == Some(&0xd9) {
                0
            } else {
                next
            };
            let index =
                (bits.pending << (8 - bits.available)) | (u32::from(next) >> bits.available);
            if let Some(&[width, value]) = self.prefix.get((index & 255) as usize) {
                bits.take(width)?;
                return Ok(value);
            }
        }
        self.canonical(bits)
    }

    // Canonical JPEG codes are assigned by length, with the all-ones
    // code reserved for padding at marker boundaries.
    fn canonical(&self, bits: &mut Bits<'_>) -> Result<u8> {
        let mut code = 0usize;
        let mut base = 0usize;
        for &count in self.lengths {
            code = 2 * code + bits.take(1)? as usize;
            let n = usize::from(count);
            if code < n {
                return Ok(self.symbols[base + code]);
            }
            base += n;
            code -= n;
        }
        Err(invalid())
    }
}

// One interrupted code and amplitude, then at most six DC/EOB pairs.
const ZERO_FILL: &[u8] = &[0; (16usize + 11 + 6 * 2 * 16).div_ceil(8)];

struct Bits<'a> {
    input: &'a [u8],
    pending: u32,
    available: u8,
    fill_eoi: bool,
}
impl Bits<'_> {
    fn pop(&mut self) -> Result<u8> {
        let (&v, next) = self.input.split_first().ok_or_else(invalid)?;
        self.input = next;
        Ok(v)
    }
    fn take(&mut self, count: u8) -> Result<u32> {
        while self.available < count {
            let mut b = self.pop()?;
            if b == 255 {
                match self.pop()? {
                    0 => {}
                    0xd9 if self.fill_eoi && self.input.is_empty() => {
                        self.fill_eoi = false;
                        self.input = ZERO_FILL;
                        b = 0;
                    }
                    _ => return Err(invalid()),
                }
            }
            self.pending = (self.pending << 8) | u32::from(b);
            self.available += 8;
        }
        self.available -= count;
        Ok((self.pending >> self.available) & ((1 << count) - 1))
    }
    fn amplitude(&mut self, width: u8) -> Result<i32> {
        if width == 0 {
            return Ok(0);
        }
        let value = self.take(width)?.cast_signed();
        Ok(if value < (1 << (width - 1)) {
            value + 1 - (1 << width)
        } else {
            value
        })
    }
    fn next_marker(&mut self) -> Result<u8> {
        if self.pop()? != 255 {
            return Err(invalid());
        }
        while self.input.first() == Some(&255) {
            self.pop()?;
        }
        self.available = 0;
        self.pop()
    }
    fn marker(&mut self, expected: u8) -> Result<()> {
        if self.next_marker()? != expected {
            return Err(invalid());
        }
        Ok(())
    }
}

/// Only after every expected block has decoded, tolerate padding or a
/// missing EOI as in the native single-scan decoder. Another scan or a
/// marker with a payload still needs the general decoder.
fn complete_scan_tail(
    bytes: &[u8],
    control: Option<&exreader_core::error::Control<'_>>,
) -> Result<()> {
    if bytes.starts_with(&[255, 0xd9]) {
        return Ok(());
    }
    let mut prefix = false;
    let mut restart = false;
    for chunk in bytes.chunks(65536) {
        check_cancelled(control)?;
        for &byte in chunk {
            if prefix {
                match byte {
                    0 | 255 => {}
                    0xd0..=0xd7 if !restart => restart = true,
                    0xd9 => return Ok(()),
                    _ => return Err(invalid()),
                }
            }
            prefix = byte == 255;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Layout {
    Gray,
    Color420,
    ReducedRgb,
}

#[derive(Default)]
struct Frame<'a> {
    tables: [[Huffman<'a>; 4]; 2],
    quant: [&'a [u8]; 4],
    slots: [u8; 3],
    ids: [u8; 3],
    order: [usize; 3],
    selectors: [u8; 3],
    luma: [usize; 2],
    restart: usize,
    direct: bool,
}

fn split<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (a, b) = data.split_at_checked(n).ok_or_else(invalid)?;
    *data = b;
    Ok(a)
}

impl<'a> Frame<'a> {
    fn define(&mut self, mut data: &'a [u8]) -> Result<()> {
        if data.is_empty() {
            return Err(invalid());
        }
        while !data.is_empty() {
            let spec = split(&mut data, 1)?[0];
            if spec & !0x13 != 0 {
                return Err(invalid());
            }
            let lengths = split(&mut data, 16)?;
            let mut n = 0;
            let mut left = 1;
            for &v in lengths {
                left = 2 * left - i32::from(v);
                if left <= 0 {
                    return Err(invalid());
                }
                n += usize::from(v);
            }
            if !(1..=256).contains(&n) {
                return Err(invalid());
            }
            let symbols = split(&mut data, n)?;
            self.tables[usize::from(spec >> 4)][usize::from(spec & 3)] = Huffman {
                lengths,
                symbols,
                prefix: Vec::new(),
            };
        }
        Ok(())
    }

    fn parse(mut bytes: &'a [u8], header: &Header, layout: Layout) -> Result<(Self, Bits<'a>)> {
        let n = if matches!(layout, Layout::Gray) { 1 } else { 3 };
        let mut frame = Self::default();
        let mut found = false;
        let mut adobe_rgb = false;
        let mut jfif = false;
        if split(&mut bytes, 2)? != [255, 216] {
            return Err(invalid());
        }
        for _ in 0..4096 {
            if split(&mut bytes, 1)?[0] != 255 {
                return Err(invalid());
            }
            while bytes.first() == Some(&255) {
                bytes = &bytes[1..];
            }
            let tag = split(&mut bytes, 3)?;
            let len = usize::from(u16::from_be_bytes([tag[1], tag[2]]))
                .checked_sub(2)
                .ok_or_else(invalid)?;
            let data = split(&mut bytes, len)?;
            match tag[0] {
                0xc0 => {
                    if found || len != 6 + 3 * n || data[0] != 8 || usize::from(data[5]) != n {
                        return Err(invalid());
                    }
                    for i in 0..n {
                        let (id, sampling, slot) =
                            (data[6 + i * 3], data[7 + i * 3], data[8 + i * 3]);
                        let supported = match (layout, i) {
                            (Layout::ReducedRgb, 0) => {
                                matches!(sampling, 0x11 | 0x12 | 0x21 | 0x22)
                            }
                            (Layout::Color420, 0) => sampling == 0x22,
                            _ => sampling == 0x11,
                        };
                        if !supported {
                            return Err(unsupported());
                        }
                        if i == 0 {
                            frame.luma = [usize::from(sampling >> 4), usize::from(sampling & 15)];
                        }
                        if slot > 3 || frame.ids[..i].contains(&id) {
                            return Err(invalid());
                        }
                        frame.slots[i] = slot;
                        frame.ids[i] = id;
                    }
                    if u32::from(u16::from_be_bytes([data[1], data[2]])) != header.height
                        || u32::from(u16::from_be_bytes([data[3], data[4]])) != header.width
                    {
                        return Err(invalid());
                    }
                    found = true;
                }
                0xc1 | 0xc2 => return Err(unsupported()),
                0xc4 => frame.define(data)?,
                0xdb => {
                    if data.is_empty() || !len.is_multiple_of(65) {
                        return Err(invalid());
                    }
                    for table in data.as_chunks::<65>().0 {
                        if table[0] > 3 || table[1..].contains(&0) {
                            return Err(invalid());
                        }
                        frame.quant[usize::from(table[0])] = &table[1..];
                    }
                }
                0xdd if len == 2 => {
                    frame.restart = usize::from(u16::from_be_bytes([data[0], data[1]]));
                }
                0xe0 if data.starts_with(b"JFIF\0") => jfif = true,
                0xee if data.len() >= 12 && data.starts_with(b"Adobe\0") => {
                    adobe_rgb = data[11] == 0;
                }
                0xe0..=0xef | 0xfe => {}
                0xda => {
                    if !found
                        || len != 4 + 2 * n
                        || usize::from(data[0]) != n
                        || data[len - 3..] != [0, 63, 0]
                    {
                        return Err(invalid());
                    }
                    frame.direct = frame.ids == *b"RGB" || (adobe_rgb && !jfif);
                    for i in 0..n {
                        let k = frame.ids[..n]
                            .iter()
                            .position(|&id| id == data[1 + 2 * i])
                            .ok_or_else(invalid)?;
                        let sel = data[2 + 2 * i];
                        if frame.order[..i].contains(&k)
                            || sel & !0x33 != 0
                            || frame.quant[usize::from(frame.slots[k])].is_empty()
                        {
                            return Err(invalid());
                        }
                        frame.order[i] = k;
                        frame.selectors[k] = sel;
                    }
                    for table in frame.tables.iter_mut().flatten() {
                        table.prepare();
                    }
                    return Ok((
                        frame,
                        Bits {
                            input: bytes,
                            pending: 0,
                            available: 0,
                            fill_eoi: false,
                        },
                    ));
                }
                _ => return Err(invalid()),
            }
        }
        Err(invalid())
    }

    fn restart_if_due(
        &self,
        bits: &mut Bits<'_>,
        unit: usize,
        prediction: &mut [i32; 3],
        ordered: bool,
    ) -> Result<()> {
        if self.restart != 0 && unit != 0 && unit.is_multiple_of(self.restart) {
            // The bounded DC preview enforces sequence numbers. The full
            // native entropy decoder resets at any RSTn on this boundary.
            if ordered {
                bits.marker(0xd0 + ((unit / self.restart - 1) % 8) as u8)?;
            } else if !matches!(bits.next_marker()?, 0xd0..=0xd7) {
                return Err(invalid());
            }
            prediction.fill(0);
        }
        Ok(())
    }

    fn block_count(&self, k: usize) -> usize {
        if k == 0 {
            self.luma[0] * self.luma[1]
        } else {
            1
        }
    }

    /// Whole zero codes can repeat a predictor only when they mean
    /// DC difference zero and AC end-of-block for every component.
    fn zero_unit_bits(&self) -> Option<usize> {
        let mut count = 0;
        for (k, &sel) in self.selectors.iter().enumerate() {
            let dc = self.tables[0][usize::from(sel >> 4)].zero_width()?;
            let ac = self.tables[1][usize::from(sel & 15)].zero_width()?;
            count += self.block_count(k) * (dc + ac);
        }
        Some(count)
    }

    /// At scan start and after a restart the native decoder prefetches
    /// one 32-bit word. If EOI interrupts that first read, later refills
    /// supply zero bits. Restrict this to the last MCU and to tables for
    /// which any whole zero code means DC delta zero or end of block.
    fn final_prefetch(&self, unit: usize, total: usize, input: &[u8]) -> bool {
        if unit + 1 != total
            || unit != 0 && (self.restart == 0 || !unit.is_multiple_of(self.restart))
        {
            return false;
        }
        let Some(mut bytes) = input.strip_suffix(&[255, 0xd9]) else {
            return false;
        };
        for _ in 0..size_of::<u32>() {
            let Some((&byte, rest)) = bytes.split_first() else {
                return self.zero_unit_bits().is_some();
            };
            bytes = if byte == 255 {
                let Some(unstuffed) = rest.strip_prefix(&[0]) else {
                    return false;
                };
                unstuffed
            } else {
                rest
            };
        }
        false
    }

    fn block(
        &self,
        bits: &mut Bits<'_>,
        component: usize,
        pred: &mut i32,
        mut coefficients: Option<&mut [i16; 64]>,
    ) -> Result<(u8, bool)> {
        const ZIGZAG: [usize; 64] = [
            0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34,
            27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37,
            44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
        ];
        let tables = self.selectors[component];
        let width = self.tables[0][usize::from(tables >> 4)].symbol(bits)?;
        if width > 11 {
            return Err(invalid());
        }
        *pred = pred
            .checked_add(bits.amplitude(width)?)
            .ok_or_else(invalid)?;
        let q = self.quant[usize::from(self.slots[component])];
        let dc = pred
            .checked_mul(i32::from(q[0]))
            .filter(|v| i16::try_from(*v).is_ok())
            .ok_or_else(invalid)?;
        let mut has_ac = false;
        let ac = &self.tables[1][usize::from(tables & 15)];
        let mut next = 1;
        while next < 64 {
            let symbol = ac.symbol(bits)?;
            if symbol == 0 {
                break;
            }
            let mag = symbol & 15;
            next += 1 + usize::from(symbol >> 4);
            if next > 64 || mag > 10 || (mag == 0 && symbol != 0xf0) {
                return Err(invalid());
            }
            if mag == 0 {
                continue;
            }
            if let Some(out) = &mut coefficients {
                // Flat blocks need only their average. Reuse the scratch
                // array and clear it on the first nonzero AC amplitude.
                if !has_ac {
                    out.fill(0);
                    out[0] = dc as i16;
                }
                let value = bits.amplitude(mag)? * i32::from(q[next - 1]);
                out[ZIGZAG[next - 1]] = i16::try_from(value).map_err(|_| invalid())?;
            } else {
                bits.take(mag)?;
            }
            has_ac = true;
        }
        Ok((((dc + 4).div_euclid(8) + 128).clamp(0, 255) as u8, has_ac))
    }
}

/// Validate every supplied code up to a premature, terminal EOI. Only the
/// interrupted MCU needs actual zero-bit lookahead. The rest repeat the
/// current DC predictors and have a known encoded length.
pub(super) fn missing_scan_bits(
    bytes: &[u8],
    header: &Header,
    control: Option<&exreader_core::error::Control<'_>>,
) -> Result<usize> {
    let (frame, mut bits) = Frame::parse(bytes, header, Layout::ReducedRgb)?;
    if frame.restart != 0 {
        return Err(invalid());
    }
    let per_unit = frame.zero_unit_bits().ok_or_else(invalid)?;
    let [h, v] = frame.luma;
    let total = (header.width as usize).div_ceil(8 * h) * (header.height as usize).div_ceil(8 * v);
    let mut prediction = [0; 3];
    bits.fill_eoi = true;
    for unit in 0..total {
        if unit.is_multiple_of(64) {
            check_cancelled(control)?;
        }
        for k in frame.order {
            for _ in 0..frame.block_count(k) {
                frame.block(&mut bits, k, &mut prediction[k], None)?;
            }
        }
        if !bits.fill_eoi {
            // take() consumed the first zero byte when it met EOI.
            let used = 8 * (1 + ZERO_FILL.len() - bits.input.len()) - usize::from(bits.available);
            return Ok(used + (total - unit - 1) * per_unit);
        }
    }
    Err(invalid())
}

// Factor the exact 12-bit integer basis into shared even and odd terms.
// Keep the asymmetry of the native rounded coefficients (5352 vs 5350).
// The largest intermediate absolute coefficient sum is 27430, and the
// final sums are bounded by 8 * 5683. Both fit i32 for every i16 input,
// including the second pass's rounding bias.
#[inline]
fn inverse_line(input: [i16; 8]) -> [i32; 8] {
    let [c0, c1, c2, c3, c4, c5, c6, c7] = input.map(i32::from);
    let sum = (c0 + c4) << 12;
    let diff = (c0 - c4) << 12;
    let shared = 2217 * (c2 + c6);
    let outer = shared + 3135 * c2;
    let inner = shared - 7567 * c6;
    let (even0, even3) = (sum + outer, sum - outer);
    let (even1, even2) = (diff + inner, diff - inner);

    let common = 4816 * (c1 + c3 + c5 + c7);
    let outer = common - 3685 * (c1 + c7);
    let inner = common - 10497 * (c3 + c5);
    let first = 1597 * (c1 + c5);
    let second = 8034 * (c3 + c7);
    let odd0 = outer - first + 6149 * c1;
    let odd1 = inner - second + 12586 * c3;
    let odd2 = inner - first + 8410 * c5;
    let odd3 = outer - second + 1223 * c7;
    [
        even0 + odd0,
        even1 + odd1,
        even2 + odd2,
        even3 + odd3,
        even3 - odd3,
        even2 - odd2,
        even1 - odd1,
        even0 - odd0,
    ]
}

fn inverse_block(coefficients: &[i16; 64]) -> Result<[[u8; 8]; 8]> {
    let mut rows = [[0i16; 8]; 8];
    for x in 0..8 {
        let column = inverse_line(std::array::from_fn(|y| coefficients[y * 8 + x]));
        for (row, v) in rows.iter_mut().zip(column) {
            // Retain two fractional bits for the horizontal pass.
            row[x] = i16::try_from((v + 512) >> 10).map_err(|_| invalid())?;
        }
    }
    Ok(rows.map(|row| inverse_line(row).map(|v| (((v + 65536) >> 17) + 128).clamp(0, 255) as u8)))
}

pub(super) fn planes_420(
    src: &Source<'_, '_>,
    header: &Header,
    bytes: &[u8],
    planes: &mut [&mut [u8]; 3],
    output_stride: usize,
    band_rows: usize,
) -> Result<bool> {
    let (frame, mut bits) = Frame::parse(bytes, header, Layout::Color420)?;
    let w = header.width as usize;
    let h = header.height as usize;
    let widths = [w, w.div_ceil(2), w.div_ceil(2)];
    let heights = [h, h.div_ceil(2), h.div_ceil(2)];
    if band_rows == 0
        || band_rows > h
        || (band_rows < h && !band_rows.is_multiple_of(16))
        || output_stride < w
    {
        return Err(invalid());
    }
    for (i, plane) in planes.iter().enumerate() {
        let stride = if i == 0 { output_stride } else { widths[i] };
        if stride.checked_mul(heights[i]) != Some(plane.len()) {
            return Err(invalid());
        }
    }
    let mx = w.div_ceil(16);
    // Each MCU row lies entirely in one band. Store its luma tightly
    // at the start of that band's RGB buffer. Leave the shared chroma
    // planes contiguous so upsampling can read across every seam.
    let units_per_band = mx * band_rows.div_ceil(16);
    let mut next_band = units_per_band;
    let mut luma_gap = 0;
    let mut prediction = [0; 3];
    let mut coefficients = [0; 64];
    let total = mx * h.div_ceil(16);
    for unit in 0..total {
        if unit.is_multiple_of(64) {
            check_cancelled(src.control)?;
        }
        frame.restart_if_due(&mut bits, unit, &mut prediction, false)?;
        if unit == next_band {
            luma_gap += band_rows * (output_stride - w);
            next_band += units_per_band;
        }
        if unit + 1 == total {
            bits.fill_eoi = frame.final_prefetch(unit, total, bits.input);
        }
        for k in frame.order {
            let side = if k == 0 { 2 } else { 1 };
            let width = widths[k];
            let gap = if k == 0 { luma_gap } else { 0 };
            for index in 0..side * side {
                let (average, has_ac) =
                    frame.block(&mut bits, k, &mut prediction[k], Some(&mut coefficients))?;
                let x = ((unit % mx) * side + index % side) * 8;
                let y = ((unit / mx) * side + index / side) * 8;
                if x >= width || y >= heights[k] {
                    continue;
                }
                let rows = if has_ac {
                    inverse_block(&coefficients)?
                } else {
                    [[average; 8]; 8]
                };
                // Only the last block of a row can need a short copy.
                // The common eight-byte store has no dynamic copy length.
                let lines = rows.iter().take(heights[k] - y).enumerate();
                if width - x >= 8 {
                    for (dy, row) in lines {
                        let at = gap + (y + dy) * width + x;
                        planes[k][at..at + 8].copy_from_slice(row);
                    }
                } else {
                    let count = width - x;
                    for (dy, row) in lines {
                        let at = gap + (y + dy) * width + x;
                        planes[k][at..at + count].copy_from_slice(&row[..count]);
                    }
                }
            }
        }
    }
    complete_scan_tail(bits.input, src.control)?;
    Ok(frame.direct)
}

pub(super) fn read(
    src: &Source<'_, '_>,
    header: &Header,
    components: usize,
    native_reader: bool,
) -> Result<Samples<'static>> {
    let bytes = src.stream.raw_data();
    let layout = match components {
        1 => Layout::Gray,
        3 => Layout::Color420,
        _ => return Err(unsupported()),
    };
    let transform = super::jpeg::transform(src)?;
    // The native reader checks the PDF dimensions before selecting the
    // coefficient preview. The strict entry point rejects unsupported
    // sampling first, even if the dimensions also disagree.
    let check = || super::jpeg::check_frame(&bytes, header, components, transform);
    if native_reader {
        check()?;
    }
    let (frame, mut bits) = Frame::parse(&bytes, header, layout)?;
    if !native_reader {
        check()?;
    }
    let width = header.width.div_ceil(8) as usize;
    let height = header.height.div_ceil(8) as usize;
    let side = if components == 3 { 2 } else { 1 };
    let mx = width.div_ceil(side);
    let total = mx * height.div_ceil(side);
    let mut output = vec![0; width * height * components];
    let mut prediction = [0; 3];
    for unit in 0..total {
        if unit.is_multiple_of(64) {
            check_cancelled(src.control)?;
        }
        frame.restart_if_due(&mut bits, unit, &mut prediction, true)?;
        let mut values = [[0; 4]; 3];
        for &k in &frame.order[..components] {
            for dst in &mut values[k][..frame.block_count(k)] {
                *dst = frame.block(&mut bits, k, &mut prediction[k], None)?.0;
            }
        }
        if components == 1 {
            output[unit] = values[0][0];
            continue;
        }
        let u = values[1][0];
        let v = values[2][0];
        for (index, &luma) in values[0].iter().enumerate() {
            let x = (unit % mx) * 2 + index % 2;
            let y = (unit / mx) * 2 + index / 2;
            if x < width && y < height {
                let start = (y * width + x) * 3;
                let color = if frame.direct {
                    [luma, u, v]
                } else {
                    super::jpeg::rgb(luma, u, v)
                };
                output[start..start + 3].copy_from_slice(&color);
            }
        }
    }
    bits.marker(0xd9)?;
    if !bits.input.is_empty() {
        return Err(invalid());
    }
    Ok(Samples {
        data: Cow::Owned(output),
        width: width as u32,
        height: height as u32,
        components,
        bpc: 8,
        stride: width * components,
    })
}

#[cfg(test)]
mod tests {
    use super::{Bits, Frame, Huffman, inverse_block, inverse_line};

    // The original dense basis is independent of the butterfly. Mirror
    // its rows by negating the odd frequencies and accumulate in i64.
    fn dense_line(input: [i16; 8]) -> [i32; 8] {
        const BASIS: [[i32; 8]; 4] = [
            [4096, 5683, 5352, 4816, 4096, 3219, 2217, 1131],
            [4096, 4816, 2217, -1129, -4096, -5681, -5350, -3218],
            [4096, 3219, -2217, -5681, -4096, 1132, 5350, 4816],
            [4096, 1131, -5352, -3218, 4096, 4816, -2217, -5680],
        ];
        std::array::from_fn(|i| {
            let weights = BASIS[i.min(7 - i)];
            let mut sum = 0i64;
            for (j, (&value, weight)) in input.iter().zip(weights).enumerate() {
                let term = i64::from(value) * i64::from(weight);
                sum += if i >= 4 && j % 2 == 1 { -term } else { term };
            }
            i32::try_from(sum).unwrap()
        })
    }

    #[test]
    fn butterfly_matches_every_impulse_and_extreme_sign_combination() {
        for i in 0..8 {
            for value in [i16::MIN, -1, 1, i16::MAX] {
                let mut input = [0; 8];
                input[i] = value;
                assert_eq!(inverse_line(input), dense_line(input));
            }
        }
        for signs in 0..256 {
            let input = std::array::from_fn(|i| {
                if signs & (1 << i) == 0 {
                    i16::MIN
                } else {
                    i16::MAX
                }
            });
            assert_eq!(inverse_line(input), dense_line(input));
        }
    }

    fn dense_block(input: &[i16; 64]) -> Option<[[u8; 8]; 8]> {
        let mut rows = [[0i16; 8]; 8];
        for x in 0..8 {
            let column = dense_line(std::array::from_fn(|y| input[y * 8 + x]));
            for (row, v) in rows.iter_mut().zip(column) {
                row[x] = i16::try_from((v + 512) >> 10).ok()?;
            }
        }
        Some(
            rows.map(|row| {
                dense_line(row).map(|v| (((v + 65536) >> 17) + 128).clamp(0, 255) as u8)
            }),
        )
    }

    #[test]
    fn two_pass_rounding_and_column_limits_match_dense_blocks() {
        for dc in [-8193, -8192, 8191, 8192] {
            let mut input = [0; 64];
            input[0] = dc;
            input[1] = 1;
            let block = inverse_block(&input);
            if (-8192..=8191).contains(&dc) {
                assert_eq!(block.unwrap(), dense_block(&input).unwrap());
            } else {
                assert_eq!(block.unwrap_err().status, super::super::Status::Format);
            }
        }
        let mut state = 1u32;
        for shift in [0, 5, 9, 13] {
            for step in [1, 3, 8, 17] {
                for _ in 0..64 {
                    let input = std::array::from_fn(|i| {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        if i % step == 0 {
                            ((state >> 16) as u16).cast_signed() >> shift
                        } else {
                            0
                        }
                    });
                    assert_eq!(inverse_block(&input).ok(), dense_block(&input));
                }
            }
        }
    }

    #[test]
    fn prefix_lookup_matches_canonical_codes_at_every_bit_offset() {
        // One code of each length: 0, 10, 110, ..., 15 ones then 0.
        let mut table = Huffman {
            lengths: &[1; 16],
            symbols: &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
            prefix: Vec::new(),
        };
        table.prepare();
        for available in 0..8 {
            for byte in 0..=255u32 {
                let input = [(byte << available) as u8, 0, 0, 255, 0xd0];
                let reader = || Bits {
                    input: &input,
                    pending: byte >> (8 - available),
                    available,
                    fill_eoi: false,
                };
                let (mut actual, mut reference) = (reader(), reader());
                assert_eq!(
                    table.symbol(&mut actual).unwrap(),
                    table.canonical(&mut reference).unwrap()
                );
                assert_eq!(actual.available, reference.available);
                assert_eq!(actual.input, reference.input);
                assert_eq!(actual.pending, reference.pending);
            }
        }
        let mut bits = Bits {
            input: &[255, 0xd1, 255, 0, 254, 255, 0xd9],
            pending: 0,
            available: 1,
            fill_eoi: false,
        };
        assert_eq!(table.symbol(&mut bits).unwrap(), 1);
        bits.marker(0xd1).unwrap();
        assert_eq!(table.symbol(&mut bits).unwrap(), 16);
        bits.marker(0xd9).unwrap();
        assert!(table.symbol(&mut bits).is_err());
        let mut missing = Bits {
            input: &[255, 0xd0],
            pending: 1,
            available: 1,
            fill_eoi: false,
        };
        assert!(table.symbol(&mut missing).is_err());
    }

    #[test]
    fn final_prefetch_never_pads_a_middle_unit_or_a_missing_restart() {
        let mut frame = Frame {
            restart: 2,
            luma: [2, 2],
            ..Frame::default()
        };
        frame.tables[0][0].lengths = &[1];
        frame.tables[1][0].lengths = &[1];
        frame.tables[0][0].symbols = &[0];
        frame.tables[1][0].symbols = &[0];
        let end = &[255, 0xd9];
        assert!(frame.final_prefetch(0, 1, end));
        assert!(frame.final_prefetch(4, 5, &[255, 0, 1, 2, 255, 0xd9]));
        assert!(!frame.final_prefetch(2, 5, end));
        assert!(!frame.final_prefetch(3, 4, end));
        assert!(!frame.final_prefetch(4, 5, &[1, 2, 3, 4, 255, 0xd9]));
        assert!(!frame.final_prefetch(4, 5, &[255, 0xd4, 255, 0xd9]));
        assert!(!frame.final_prefetch(4, 5, &[1, 2]));
        let mut bits = Bits {
            input: end,
            pending: 0,
            available: 0,
            fill_eoi: false,
        };
        assert!(
            frame
                .restart_if_due(&mut bits, 4, &mut [0; 3], false)
                .is_err()
        );
        frame.tables[1][0].symbols = &[1];
        assert!(!frame.final_prefetch(4, 5, end));
    }

    #[test]
    fn dc_preview_and_full_blocks_consume_the_same_ac_and_zero_runs() {
        let mut frame = Frame::default();
        frame.quant[0] = &[1; 64];
        frame.tables[0][0] = Huffman {
            lengths: &[1],
            symbols: &[0],
            prefix: Vec::new(),
        };
        frame.tables[1][0] = Huffman {
            lengths: &[1, 1, 1],
            symbols: &[0, 1, 0xf0],
            prefix: Vec::new(),
        };
        for table in frame.tables.iter_mut().flatten() {
            table.prepare();
        }
        let mut scratch = [77; 64];
        // DC delta 0 followed by an AC +1, EOB, a 16-zero run, AC -1.
        for (code, ac) in [(0x50, 1), (0x00, 0), (0x60, 0), (0x40, -1)] {
            let input = [code, 255, 0xd9];
            let reader = || Bits {
                input: &input,
                pending: 0,
                available: 0,
                fill_eoi: false,
            };
            let (mut full, mut preview) = (reader(), reader());
            let mut pred = 16;
            let output = frame
                .block(&mut full, 0, &mut pred, Some(&mut scratch))
                .unwrap();
            assert_eq!(output, (130, ac != 0));
            assert_eq!(
                frame.block(&mut preview, 0, &mut pred, None).unwrap(),
                output
            );
            assert_eq!(full.available, preview.available);
            if ac != 0 {
                assert_eq!(&scratch[..2], &[16, ac]);
                assert!(scratch[2..].iter().all(|&v| v == 0));
            }
            full.marker(0xd9).unwrap();
            preview.marker(0xd9).unwrap();
        }
    }
}
