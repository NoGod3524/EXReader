// SPDX-License-Identifier: MIT
//! Reduce predictor-free, exceptionally compressible Flate previews above
//! the full-sample ceiling. The decoder retains only DEFLATE history, one
//! row of box sums, and the reduced image. Never decode to a source plane.
mod codes;
use super::{Cow, Error, EvalBudget, Header, Result, Samples, Source, Target, bad};
use codes::Bits;

fn invalid() -> Error {
    bad("compressed preview stream")
}

pub(super) fn eligible(src: &Source<'_, '_>, target: &Target) -> Result<bool> {
    Ok(!src.inline
        && target.reduce_masks
        && !target.tile
        && target.size.iter().all(|&s| s <= 1024.)
        && src.stream.filters().as_slice() == [super::Filter::FlateDecode]
        && src.get(b"DecodeParms", b"DP").is_none()
        && src.get(b"Mask", b"").is_none()
        && !src.boolean(b"ImageMask", b"IM")?
        && src.integer(b"BitsPerComponent", b"BPC")? == Some(8))
}

pub(super) fn read(
    src: &Source<'_, '_>,
    header: &Header,
    channels: usize,
    budget: &mut EvalBudget<'_>,
) -> Result<Samples<'static>> {
    let raw = src.stream.raw_data();
    reduce(
        &raw,
        header.width as usize,
        header.height as usize,
        channels,
        budget,
    )
}

fn reduce(
    input: &[u8],
    width: usize,
    height: usize,
    channels: usize,
    budget: &mut EvalBudget<'_>,
) -> Result<Samples<'static>> {
    let pixels = width * height;
    // A match needs at least two bits for at most 258 bytes. Dimensions
    // have already been checked against 16384, including on 32-bit hosts.
    if !matches!(channels, 1 | 3)
        || input.len() > pixels / 32
        || input.len() < (pixels * channels).div_ceil(1032)
    {
        return Err(Error::limit("Oversized PDF image requires compressed runs"));
    }
    let step = width.max(height).div_ceil(2048).next_power_of_two();
    let columns = width.div_ceil(step);
    let rows = height.div_ceil(step);
    let size = columns * rows * channels;
    budget.charge_runs(input.len() + size)?;
    let mut output = Reducer {
        history: vec![0; 65536],
        tags: vec![0; 4096],
        stride: width * channels,
        span: step * channels,
        channels,
        step,
        sums: vec![0; columns * channels],
        data: Vec::with_capacity(size),
        limit: pixels * channels,
        pos: 0,
        column: 0,
        row: 0,
        work: 0,
        adler: [1, 0],
    };
    output.decode(input, budget)?;
    if output.data.len() != size {
        return Err(invalid());
    }
    Ok(Samples {
        width: columns as u32,
        height: rows as u32,
        bpc: 8,
        components: channels,
        stride: columns * channels,
        data: Cow::Owned(output.data),
    })
}

struct Reducer {
    // Two windows: replacing a partial block must not invalidate a live
    // distance-32768 reference. A nonzero tag means 16 identical samples.
    history: Vec<u8>,
    tags: Vec<u16>,
    stride: usize,
    span: usize,
    channels: usize,
    step: usize,
    sums: Vec<u32>,
    data: Vec<u8>,
    limit: usize,
    pos: usize,
    column: usize,
    row: usize,
    work: usize,
    adler: [u64; 2],
}

impl Reducer {
    fn previous(&self, distance: usize) -> u8 {
        let at = (self.pos - distance) & 65535;
        match self.tags[at / 16] {
            0 => self.history[at],
            tag => (tag - 1) as u8,
        }
    }

    fn end_row(&mut self) {
        self.adler[0] %= 65521;
        self.adler[1] %= 65521;
        self.column = 0;
        self.row += 1;
        if !self.row.is_multiple_of(self.step) && self.pos != self.limit {
            return;
        }
        let rows = (self.row - 1) % self.step + 1;
        for (x, cell) in self.sums.chunks_exact(self.channels).enumerate() {
            let width = (self.stride - x * self.span).min(self.span) / self.channels;
            let area = (rows * width) as u32;
            for &sum in cell {
                self.data.push(((sum + area / 2) / area) as u8);
            }
        }
        self.sums.fill(0);
    }

    fn literal(&mut self, value: u8) {
        let at = self.pos & 65535;
        if at.is_multiple_of(16) {
            self.tags[at / 16] = 0;
        }
        self.history[at] = value;
        self.adler[0] += u64::from(value);
        self.adler[1] += self.adler[0];
        self.work += 1;
        self.sums[(self.column / self.span) * self.channels + self.column % self.channels] +=
            u32::from(value);
        self.column += 1;
        self.pos += 1;
        if self.column == self.stride {
            self.end_row();
        }
    }

    fn repeat(&mut self, n: usize) {
        let value = self.previous(1);
        let head = self.pos.wrapping_neg() & 15;
        let end = n - ((n - head) & 15);
        for i in (head..end).step_by(16) {
            self.tags[((self.pos + i) & 65535) / 16] = u16::from(value) + 1;
        }
        let at = self.pos & 65535;
        self.history[at..at + head].fill(value);
        if end < n {
            let tail = (self.pos + end) & 65535;
            self.tags[tail / 16] = 0;
            self.history[tail..tail + (n - end)].fill(value);
        }
        // Closed-form Adler update for this match (maximum length 258).
        let length = n as u64;
        self.adler[1] += length * self.adler[0] + u64::from(value) * length * (length + 1) / 2;
        self.adler[0] += length * u64::from(value);
        self.work += head + (n - end) + (end - head) / 16;
        let mut done = 0;
        while done < n {
            let bucket = self.column / self.span;
            let count = (n - done)
                .min(self.stride - self.column)
                .min((bucket + 1) * self.span - self.column);
            let first = bucket * self.channels;
            if self.channels == 1 {
                self.sums[first] += u32::from(value) * count as u32;
            } else {
                let base = u32::from(value) * (count / 3) as u32;
                for idx in first..first + 3 {
                    self.sums[idx] += base;
                }
                for j in 0..count % 3 {
                    self.sums[first + (self.column + j) % 3] += u32::from(value);
                }
            }
            if done < end && done + count > head {
                self.work += self.channels;
            }
            self.column += count;
            self.pos += count;
            done += count;
            if self.column == self.stride {
                self.end_row();
            }
        }
    }

    fn decode(&mut self, input: &[u8], budget: &mut EvalBudget<'_>) -> Result<()> {
        let mut bits = Bits::new(input);
        let header = bits.bytes(2)?;
        let cmf = header[0];
        if cmf & 15 != 8
            || cmf > 120
            || header[1] & 32 != 0
            || !u16::from_be_bytes([cmf, header[1]]).is_multiple_of(31)
        {
            return Err(invalid());
        }
        let window = 1usize << (8 + (cmf >> 4));
        loop {
            let last = bits.take(1)?;
            let kind = bits.take(2)?;
            budget.charge_runs(1)?;
            match kind {
                0 => {
                    let raw = bits.bytes(4)?;
                    let count = u16::from_le_bytes([raw[0], raw[1]]);
                    if !count != u16::from_le_bytes([raw[2], raw[3]])
                        || usize::from(count) > self.limit - self.pos
                    {
                        return Err(invalid());
                    }
                    budget.charge_runs(usize::from(count))?;
                    for &value in bits.bytes(usize::from(count))? {
                        self.literal(value);
                    }
                    self.work = 0;
                }
                1 | 2 => self.block(&mut bits, kind, window, budget)?,
                _ => return Err(invalid()),
            }
            if last != 0 {
                break;
            }
        }
        let check = (self.adler[1] << 16) | self.adler[0];
        if self.pos != self.limit
            || bits.bytes(4)? != (check as u32).to_be_bytes()
            || !bits
                .tail()
                .iter()
                .all(|v| matches!(v, 0 | 9 | 10 | 12 | 13 | 32))
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn block(
        &mut self,
        bits: &mut Bits<'_>,
        kind: usize,
        window: usize,
        budget: &mut EvalBudget<'_>,
    ) -> Result<()> {
        const LENGTH: [usize; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
            115, 131, 163, 195, 227, 258,
        ];
        budget.charge_runs(320)?;
        let (lit, dist) = bits.trees(kind)?;
        loop {
            let symbol = lit.symbol(bits)?;
            if symbol == 256 {
                break;
            }
            if self.pos == self.limit || symbol > 285 {
                return Err(invalid());
            }
            if symbol < 256 {
                self.literal(symbol as u8);
            } else {
                let index = symbol - 257;
                let extra = if index < 8 || index == 28 {
                    0
                } else {
                    index / 4 - 1
                };
                let count = LENGTH[index] + bits.take(extra)?;
                let code = dist.symbol(bits)?;
                if code > 29 || count > self.limit - self.pos {
                    return Err(invalid());
                }
                let distance = if code < 4 {
                    code + 1
                } else {
                    let shift = code / 2 - 1;
                    1 + ((2 + (code & 1)) << shift) + bits.take(shift)?
                };
                if distance > window || distance > self.pos {
                    return Err(invalid());
                }
                if distance == 1 && count >= 32 {
                    self.repeat(count);
                } else {
                    // Read before each write so overlapping matches repeat
                    // newly generated bytes even across a history wrap.
                    for _ in 0..count {
                        self.literal(self.previous(distance));
                    }
                }
            }
            if self.work >= 32768 {
                budget.charge_runs(std::mem::take(&mut self.work))?;
            }
        }
        budget.charge_runs(std::mem::take(&mut self.work))
    }
}

#[cfg(test)]
mod tests {
    use super::{EvalBudget, reduce};
    use exreader_core::error::{Control, Status};
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write as _;

    fn encode(data: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn wrapped_matches_and_partial_bands_match_scalar_boxes() {
        let (width, height) = (8193usize, 91usize);
        for channels in [1, 3] {
            let mut src = vec![0; width * height * channels];
            // Run lengths cross rows, channels, and window boundaries.
            for (i, bytes) in src.chunks_mut(2021).enumerate() {
                bytes.fill((i % 7 * 41) as u8);
                if i % 9 == 0 {
                    for (n, byte) in bytes.iter_mut().enumerate() {
                        *byte = (n % 7 * 31) as u8;
                    }
                }
            }
            let raw = encode(&src);
            let samples =
                reduce(&raw, width, height, channels, &mut EvalBudget::new(None)).unwrap();
            let mut expected = Vec::new();
            for rows in src.chunks(width * channels * 8) {
                for x in (0..width).step_by(8) {
                    let mut sum = [0usize; 3];
                    let mut count = 0;
                    for row in rows.chunks(width * channels) {
                        for pixel in
                            row[x * channels..(x + 8).min(width) * channels].chunks_exact(channels)
                        {
                            for (v, total) in pixel.iter().zip(&mut sum) {
                                *total += usize::from(*v);
                            }
                            count += 1;
                        }
                    }
                    expected.extend(
                        sum[..channels]
                            .iter()
                            .map(|n| ((n + count / 2) / count) as u8),
                    );
                }
            }
            assert_eq!(samples.data.as_ref(), expected);
        }
    }

    #[test]
    fn compressed_run_limits_cancellation_and_stream_checks() {
        let mut bytes = encode(&vec![23; 8193 * 64]);
        let status = |bytes: &[u8], budget: &mut EvalBudget<'_>| {
            reduce(bytes, 8193, 64, 1, budget).err().map(|e| e.status)
        };
        let mut budget = EvalBudget::new(None);
        assert_eq!(status(&bytes, &mut budget), None);
        assert_eq!(status(&[0; 12], &mut budget), Some(Status::Limit));
        assert_eq!(
            status(&vec![0; 8193 * 2 + 1], &mut budget),
            Some(Status::Limit)
        );
        let control = Control::with_cancel(&|| true);
        assert_eq!(
            status(&bytes, &mut EvalBudget::new(Some(&control))),
            Some(Status::Cancelled)
        );
        let mut spent = EvalBudget::new(None);
        spent.charge_runs(256 * 1024 * 1024).unwrap();
        assert_eq!(status(&bytes, &mut spent), Some(Status::Limit));
        bytes.push(10);
        assert_eq!(status(&bytes, &mut budget), None);
        bytes.push(1);
        assert_eq!(status(&bytes, &mut budget), Some(Status::Format));
        bytes.truncate(bytes.len() - 2);
        *bytes.last_mut().unwrap() ^= 1;
        assert_eq!(status(&bytes, &mut budget), Some(Status::Format));
        bytes.pop();
        assert_eq!(status(&bytes, &mut budget), Some(Status::Format));
    }
}
