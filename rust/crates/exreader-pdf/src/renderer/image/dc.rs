// SPDX-License-Identifier: MIT
//! Baseline 4:2:0 and gray JPEG scans. Previews discard AC amplitudes,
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
}

impl Huffman<'_> {
    // Canonical JPEG codes are assigned by length, with the all-ones
    // code reserved for padding at marker boundaries.
    fn symbol(&self, bits: &mut Bits<'_>) -> Result<u8> {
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

struct Bits<'a> {
    input: &'a [u8],
    pending: u32,
    available: u8,
}
impl Bits<'_> {
    fn pop(&mut self) -> Result<u8> {
        let (&v, next) = self.input.split_first().ok_or_else(invalid)?;
        self.input = next;
        Ok(v)
    }
    fn take(&mut self, count: u8) -> Result<u32> {
        while self.available < count {
            let b = self.pop()?;
            if b == 255 && self.pop()? != 0 {
                return Err(invalid());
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
    fn marker(&mut self, expected: u8) -> Result<()> {
        if self.pop()? != 255 {
            return Err(invalid());
        }
        while self.input.first() == Some(&255) {
            self.pop()?;
        }
        if self.pop()? != expected {
            return Err(invalid());
        }
        self.available = 0;
        Ok(())
    }
}

#[derive(Default)]
struct Frame<'a> {
    tables: [[Huffman<'a>; 4]; 2],
    quant: [&'a [u8]; 4],
    slots: [u8; 3],
    ids: [u8; 3],
    order: [usize; 3],
    selectors: [u8; 3],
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
            self.tables[usize::from(spec >> 4)][usize::from(spec & 3)] =
                Huffman { lengths, symbols };
        }
        Ok(())
    }

    fn parse(
        mut bytes: &'a [u8],
        header: &Header,
        n: usize,
        transform: Option<u32>,
    ) -> Result<(Self, Bits<'a>)> {
        let mut frame = Self::default();
        let mut found = false;
        let mut adobe = None;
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
                        if sampling != if n == 3 && i == 0 { 0x22 } else { 0x11 } {
                            return Err(unsupported());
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
                0xee if data.starts_with(b"Adobe") => {
                    adobe = Some(u32::from(*data.get(11).ok_or_else(invalid)?));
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
                    if transform.is_some_and(|v| v > 1 || Some(v) != adobe) {
                        return Err(invalid());
                    }
                    frame.direct = frame.ids == *b"RGB" || (adobe == Some(0) && !jfif);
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
                    return Ok((
                        frame,
                        Bits {
                            input: bytes,
                            pending: 0,
                            available: 0,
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
    ) -> Result<()> {
        if self.restart != 0 && unit != 0 && unit.is_multiple_of(self.restart) {
            bits.marker(0xd0 + ((unit / self.restart - 1) % 8) as u8)?;
            prediction.fill(0);
        }
        Ok(())
    }

    fn block(
        &self,
        bits: &mut Bits<'_>,
        component: usize,
        pred: &mut i32,
        mut coefficients: Option<&mut [i16; 64]>,
    ) -> Result<u8> {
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
        if let Some(out) = &mut coefficients {
            out[0] = dc as i16;
        }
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
            if let Some(out) = &mut coefficients {
                let value = bits.amplitude(mag)? * i32::from(q[next - 1]);
                out[ZIGZAG[next - 1]] = i16::try_from(value).map_err(|_| invalid())?;
            } else {
                bits.take(mag)?;
            }
        }
        Ok(((dc + 4).div_euclid(8) + 128).clamp(0, 255) as u8)
    }
}

// The native two-pass IDCT uses a 12-bit fixed-point butterfly. These
// rows are the weights of its eight unit impulses, including the rounding
// of negative multipliers toward zero. Mirrored rows flip the odd terms.
fn inverse_line(input: [i16; 8]) -> [i32; 8] {
    const BASIS: [[i32; 8]; 4] = [
        [4096, 5683, 5352, 4816, 4096, 3219, 2217, 1131],
        [4096, 4816, 2217, -1129, -4096, -5681, -5350, -3218],
        [4096, 3219, -2217, -5681, -4096, 1132, 5350, 4816],
        [4096, 1131, -5352, -3218, 4096, 4816, -2217, -5680],
    ];
    // 8 * 5683 * 32768 and the final rounding bias fit in i32.
    let v = input.map(i32::from);
    let mut out = [0; 8];
    for (i, b) in BASIS.iter().enumerate() {
        let even = b[0] * v[0] + b[2] * v[2] + b[4] * v[4] + b[6] * v[6];
        let odd = b[1] * v[1] + b[3] * v[3] + b[5] * v[5] + b[7] * v[7];
        out[i] = even + odd;
        out[7 - i] = even - odd;
    }
    out
}

fn inverse_block(coefficients: &[i16; 64], average: u8) -> Result<[[u8; 8]; 8]> {
    if coefficients[1..].iter().all(|&v| v == 0) {
        return Ok([[average; 8]; 8]);
    }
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
) -> Result<()> {
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(unsupported());
    }
    let (frame, mut bits) = Frame::parse(bytes, header, 3, super::jpeg::transform(src)?)?;
    if frame.direct || frame.ids != [1, 2, 3] {
        return Err(unsupported());
    }
    let w = header.width as usize;
    let h = header.height as usize;
    let widths = [w, w.div_ceil(2), w.div_ceil(2)];
    let heights = [h, h.div_ceil(2), h.div_ceil(2)];
    for (i, plane) in planes.iter().enumerate() {
        if widths[i].checked_mul(heights[i]) != Some(plane.len()) {
            return Err(invalid());
        }
    }
    let mx = w.div_ceil(16);
    let mut prediction = [0; 3];
    for unit in 0..mx * h.div_ceil(16) {
        if unit.is_multiple_of(64) {
            check_cancelled(src.control)?;
        }
        frame.restart_if_due(&mut bits, unit, &mut prediction)?;
        for k in frame.order {
            let side = if k == 0 { 2 } else { 1 };
            let width = widths[k];
            for index in 0..side * side {
                let mut coefficients = [0; 64];
                let average =
                    frame.block(&mut bits, k, &mut prediction[k], Some(&mut coefficients))?;
                let x = ((unit % mx) * side + index % side) * 8;
                let y = ((unit / mx) * side + index / side) * 8;
                if x >= width || y >= heights[k] {
                    continue;
                }
                let count = (width - x).min(8);
                let rows = inverse_block(&coefficients, average)?;
                for (dy, row) in rows.iter().take(heights[k] - y).enumerate() {
                    let at = (y + dy) * width + x;
                    planes[k][at..at + count].copy_from_slice(&row[..count]);
                }
            }
        }
    }
    bits.marker(0xd9)?;
    if !bits.input.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

fn rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let y = (i32::from(y) << 16) + 32768;
    let u = i32::from(cb) - 128;
    let v = i32::from(cr) - 128;
    [y + 91881 * v, y - 22554 * u - 46802 * v, y + 116_130 * u]
        .map(|v| (v >> 16).clamp(0, 255) as u8)
}

pub(super) fn read(
    src: &Source<'_, '_>,
    header: &Header,
    components: usize,
) -> Result<Samples<'static>> {
    let bytes = src.stream.raw_data();
    if bytes.len() > 32 * 1024 * 1024 || !matches!(components, 1 | 3) {
        return Err(unsupported());
    }
    let transform = super::jpeg::transform(src)?;
    let (frame, mut bits) = Frame::parse(&bytes, header, components, transform)?;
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
        frame.restart_if_due(&mut bits, unit, &mut prediction)?;
        let mut values = [[0; 4]; 3];
        for &k in &frame.order[..components] {
            let blocks = if k == 0 { side * side } else { 1 };
            for dst in &mut values[k][..blocks] {
                *dst = frame.block(&mut bits, k, &mut prediction[k], None)?;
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
                    rgb(luma, u, v)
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
