// SPDX-License-Identifier: MIT
//! A compressed-domain preview for baseline 4:2:0 and gray JPEG scans.
//! Decode the entire entropy stream, including AC syntax and restart
//! intervals, but retain just the average of each 8x8 component block.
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
    quant: [u8; 4],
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
                        frame.quant[usize::from(table[0])] = table[1];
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
                            || frame.quant[usize::from(frame.slots[k])] == 0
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

    fn block(&self, bits: &mut Bits<'_>, component: usize, pred: &mut i32) -> Result<u8> {
        let tables = self.selectors[component];
        let width = self.tables[0][usize::from(tables >> 4)].symbol(bits)?;
        if width > 11 {
            return Err(invalid());
        }
        if width != 0 {
            let value = bits.take(width)?.cast_signed();
            let diff = if value < (1 << (width - 1)) {
                value + 1 - (1 << width)
            } else {
                value
            };
            *pred = pred.checked_add(diff).ok_or_else(invalid)?;
        }
        let q = i32::from(self.quant[usize::from(self.slots[component])]);
        let dc = pred
            .checked_mul(q)
            .filter(|v| i16::try_from(*v).is_ok())
            .ok_or_else(invalid)?;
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
            bits.take(mag)?;
        }
        Ok(((dc + 4).div_euclid(8) + 128).clamp(0, 255) as u8)
    }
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
        if frame.restart != 0 && unit != 0 && unit.is_multiple_of(frame.restart) {
            bits.marker(0xd0 + ((unit / frame.restart - 1) % 8) as u8)?;
            prediction.fill(0);
        }
        let mut values = [[0; 4]; 3];
        for &k in &frame.order[..components] {
            let blocks = if k == 0 { side * side } else { 1 };
            for dst in &mut values[k][..blocks] {
                *dst = frame.block(&mut bits, k, &mut prediction[k])?;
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
