// SPDX-License-Identifier: MIT

//! Native raw FLAC bitstream decoder mirroring `exr_flac_*` in
//! `include/exr/audio.h` and `src/flac.c`.
//!
//! Per-frame CRC-8 and CRC-16 are verified; whole-stream MD5 and Ogg FLAC
//! containers are outside this decoder's scope.

use std::path::Path;
use std::sync::Arc;

use exreader_core::error::{Control, Error, Result, Stage, check_cancelled, poll_control};
use exreader_core::source::{ByteSource, FileSource};

use crate::wave::{MAX_AUDIO_READ_FRAMES, read_exact_checked};

/// Sentinel indicating unspecified STREAMINFO total sample count (`UINT64_MAX`).
pub const UNKNOWN_FRAMES: u64 = u64::MAX;

const FLAC_INDEX: usize = 4_096;
const FLAC_WORK_FRAMES: u64 = 16_777_216;
const FLAC_WORK_BYTES: u64 = 268_435_456;
const FLAC_MAX_METADATA_BYTES: u64 = 67_108_864;
const FLAC_MAX_METADATA_BLOCKS: usize = 65_536;
const FLAC_MAX_SEEK_POINTS: usize = 65_536;
const FLAC_MAX_FRAME_BYTES: u64 = 33_554_432;
const FLAC_MAX_SAMPLE: u64 = 0x0f_ffff_ffff;

/// Format description for a raw FLAC stream (`exr_flac_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlacInfo {
    /// Sampling rate in Hz.
    pub sample_rate: u32,
    /// Channel count (`1..=8`).
    pub channels: u32,
    /// Bits per sample (`4..=32`).
    pub bits_per_sample: u32,
    /// Total sample frames, or [`UNKNOWN_FRAMES`] until verified EOF.
    pub frames: u64,
}

#[derive(Debug, Clone, Copy)]
struct FlacPoint {
    sample: u64,
    offset: u64,
    number: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct FlacFrame {
    first: u64,
    number: u64,
    next: u64,
    count: usize,
    assignment: u32,
    variable: bool,
}

/// Native raw FLAC decoder (`exr_flac`).
pub struct FlacReader {
    source: Arc<dyn ByteSource>,
    info: FlacInfo,
    minimum_block: usize,
    maximum_block: usize,
    maximum_frame: u64,
    index: Vec<FlacPoint>,
    seek: Vec<FlacPoint>,
    frontier: FlacPoint,
    stride: u64,
    samples: Vec<i64>,
    unknown: bool,
    strategy: Option<bool>,
}

fn be16(p: &[u8]) -> u32 {
    (u32::from(p[0]) << 8) | u32::from(p[1])
}

fn be24(p: &[u8]) -> u32 {
    (u32::from(p[0]) << 16) | be16(&p[1..])
}

fn be64(p: &[u8]) -> u64 {
    let mut n = 0u64;
    for &b in &p[..8] {
        n = (n << 8) | u64::from(b);
    }
    n
}

fn sample_in_range(v: i64, width: u32) -> bool {
    let limit = 1i64 << (width - 1);
    v >= -limit && v < limit
}

struct BitReader<'a> {
    source: &'a dyn ByteSource,
    source_size: u64,
    control: Option<&'a Control<'a>>,
    at: u64,
    start: u64,
    work_start: u64,
    bytes: [u8; 4096],
    pos: usize,
    size: usize,
    byte: u8,
    left: u8,
    crc8: u8,
    crc16: u16,
}

impl<'a> BitReader<'a> {
    fn new(
        source: &'a dyn ByteSource,
        offset: u64,
        work_start: u64,
        control: Option<&'a Control<'a>>,
    ) -> Self {
        Self {
            source,
            source_size: source.size(),
            control,
            at: offset,
            start: offset,
            work_start,
            bytes: [0u8; 4096],
            pos: 0,
            size: 0,
            byte: 0,
            left: 0,
            crc8: 0,
            crc16: 0,
        }
    }

    fn next_byte(&mut self) -> Result<u8> {
        if self.at - self.start >= FLAC_MAX_FRAME_BYTES {
            return Err(Error::limit("FLAC frame exceeds 32 MiB"));
        }
        if self.at - self.work_start >= FLAC_WORK_BYTES {
            return Err(Error::limit(
                "FLAC read exceeds 256 MiB scan budget; retry continues from verified index",
            ));
        }
        if self.pos == self.size {
            let remaining = self.source_size - self.at;
            if remaining == 0 {
                return Err(Error::format("Truncated FLAC frame"));
            }
            self.size = remaining.min(self.bytes.len() as u64) as usize;
            self.pos = 0;
            read_exact_checked(
                self.source,
                self.at,
                &mut self.bytes[..self.size],
                self.control,
                "FLAC",
            )?;
        }
        let v = self.bytes[self.pos];
        self.pos += 1;
        self.at += 1;
        self.crc8 ^= v;
        self.crc16 ^= u16::from(v) << 8;
        for _ in 0..8 {
            self.crc8 = (self.crc8 << 1) ^ if (self.crc8 & 0x80) != 0 { 0x07 } else { 0 };
            self.crc16 = (self.crc16 << 1)
                ^ if (self.crc16 & 0x8000) != 0 {
                    0x8005
                } else {
                    0
                };
        }
        Ok(v)
    }

    fn read_bits(&mut self, mut n: u32) -> Result<u64> {
        let mut result = 0u64;
        while n > 0 {
            if self.left == 0 {
                self.byte = self.next_byte()?;
                self.left = 8;
            }
            let take = n.min(u32::from(self.left));
            self.left -= take as u8;
            let part = (u32::from(self.byte) >> self.left) & ((1u32 << take) - 1);
            result = (result << take) | u64::from(part);
            n -= take;
        }
        Ok(result)
    }

    fn read_signed_bits(&mut self, n: u32) -> Result<i64> {
        if n == 0 || n > 33 {
            return Err(Error::format("Invalid FLAC signed sample width"));
        }
        let v = self.read_bits(n)?;
        let sign = 1u64 << (n - 1);
        if (v & sign) != 0 {
            Ok(v.cast_signed() - (1i64 << n))
        } else {
            Ok(v.cast_signed())
        }
    }

    fn read_unary(&mut self, maximum: u64) -> Result<u64> {
        let mut n = 0u64;
        loop {
            if self.read_bits(1)? != 0 {
                return Ok(n);
            }
            n += 1;
            if n > maximum {
                return Err(Error::format("FLAC unary value exceeds sample range"));
            }
            if n.trailing_zeros() >= 12 {
                check_cancelled(self.control)?;
            }
        }
    }

    fn read_coded_number(&mut self) -> Result<u64> {
        let first = self.next_byte()?;
        if first < 0x80 {
            return Ok(u64::from(first));
        }
        if !(0xc0..0xff).contains(&first) {
            return Err(Error::format("Invalid FLAC coded frame number"));
        }
        let mut n = 0u32;
        while n < 8 && (first & (0x80 >> n)) != 0 {
            n += 1;
        }
        if !(2..=7).contains(&n) {
            return Err(Error::format("Invalid FLAC coded frame number"));
        }
        let mut value = u64::from(first & ((1u8 << (7 - n)) - 1));
        for _ in 1..n {
            let c = self.next_byte()?;
            if (c & 0xc0) != 0x80 {
                return Err(Error::format("Invalid FLAC frame-number continuation"));
            }
            value = (value << 6) | u64::from(c & 0x3f);
        }
        let min = if n == 2 { 128 } else { 1u64 << (5 * n - 4) };
        if value < min || value > FLAC_MAX_SAMPLE {
            return Err(Error::format("Noncanonical FLAC coded frame number"));
        }
        Ok(value)
    }

    fn parse_header(&mut self, info: &FlacInfo, max_block: usize) -> Result<FlacFrame> {
        const RATES: [u32; 12] = [
            0, 88_200, 176_400, 192_000, 8_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
            96_000,
        ];
        const WIDTHS: [u32; 8] = [0, 8, 12, 0, 16, 20, 24, 32];

        let sync_a = self.next_byte()?;
        let sync_b = self.next_byte()?;
        let block_rate = self.next_byte()?;
        let chan_width = self.next_byte()?;
        if sync_a != 0xff || (sync_b & 0xfe) != 0xf8 || (chan_width & 1) != 0 {
            return Err(Error::format("Invalid FLAC frame sync/reserved bits"));
        }
        let variable = (sync_b & 1) != 0;
        let block_code = block_rate >> 4;
        let rate_code = block_rate & 15;
        let assignment = u32::from(chan_width >> 4);
        let width_code = ((chan_width >> 1) & 7) as usize;
        if block_code == 0 || rate_code == 15 || width_code == 3 || assignment > 10 {
            return Err(Error::format("Reserved FLAC frame header code"));
        }
        let number = self.read_coded_number()?;
        if !variable && number > 0x7fff_ffff {
            return Err(Error::format("FLAC fixed frame number exceeds 31 bits"));
        }
        let count = match block_code {
            1 => 192usize,
            2..=5 => 576usize << (block_code - 2),
            6 => self.read_bits(8)? as usize + 1,
            7 => self.read_bits(16)? as usize + 1,
            _ => 256usize << (block_code - 8),
        };
        let sample_rate = if rate_code <= 11 {
            RATES[rate_code as usize]
        } else {
            let v = self.read_bits(if rate_code == 12 { 8 } else { 16 })? as u32;
            let mult = if rate_code == 12 {
                1_000
            } else if rate_code == 14 {
                10
            } else {
                1
            };
            let rate = v * mult;
            if rate == 0 {
                return Err(Error::format("Zero explicit FLAC audio sample rate"));
            }
            rate
        };
        let _crc = self.next_byte()?;
        if self.crc8 != 0 {
            return Err(Error::format("FLAC header CRC mismatch"));
        }
        let channels = if assignment <= 7 { assignment + 1 } else { 2 };
        if (sample_rate != 0 && sample_rate != info.sample_rate)
            || (width_code != 0 && WIDTHS[width_code] != info.bits_per_sample)
            || channels != info.channels
            || count > max_block
        {
            return Err(Error::format("FLAC frame disagrees with STREAMINFO"));
        }
        let first = if variable {
            number
        } else {
            number * (max_block as u64)
        };
        Ok(FlacFrame {
            first,
            number,
            next: 0,
            count,
            assignment,
            variable,
        })
    }

    fn decode_residual(&mut self, samples: &mut [i64], count: usize, order: usize) -> Result<()> {
        let method = self.read_bits(2)? as u32;
        let power = self.read_bits(4)? as u32;
        if method > 1 {
            return Err(Error::format("Reserved FLAC residual coding method"));
        }
        let partitions = 1usize << power;
        if !count.is_multiple_of(partitions) || count / partitions <= order {
            return Err(Error::format("Invalid FLAC residual partition order"));
        }
        let each = count / partitions;
        let escape_param = if method == 1 { 31 } else { 15 };
        let param_bits = if method == 1 { 5 } else { 4 };
        let mut at = order;

        for partition in 0..partitions {
            let n = each - if partition == 0 { order } else { 0 };
            let parameter = self.read_bits(param_bits)? as u32;
            if parameter == escape_param {
                let raw_bits = self.read_bits(5)? as u32;
                for _ in 0..n {
                    samples[at] = if raw_bits == 0 {
                        0
                    } else {
                        self.read_signed_bits(raw_bits)?
                    };
                    at += 1;
                }
            } else {
                let max_q = u64::from(u32::MAX >> parameter);
                for _ in 0..n {
                    let q = self.read_unary(max_q)?;
                    let rem = self.read_bits(parameter)?;
                    let v = (q << parameter) | rem;
                    if v >= u64::from(u32::MAX) {
                        return Err(Error::format("FLAC residual exceeds signed 32-bit range"));
                    }
                    samples[at] = if (v & 1) != 0 {
                        -(v >> 1).cast_signed() - 1
                    } else {
                        (v >> 1).cast_signed()
                    };
                    at += 1;
                }
            }
            check_cancelled(self.control)?;
        }
        Ok(())
    }

    fn decode_subframe(&mut self, samples: &mut [i64], count: usize, mut width: u32) -> Result<()> {
        let h = self.read_bits(8)? as u32;
        if (h & 0x80) != 0 {
            return Err(Error::format("Reserved FLAC subframe bit is set"));
        }
        let kind = (h >> 1) & 0x3f;
        let mut wasted = 0u32;
        if (h & 1) != 0 {
            wasted = self.read_unary(u64::from(width - 1))? as u32 + 1;
        }
        if wasted >= width {
            return Err(Error::format("FLAC wasted bits exceed sample width"));
        }
        width -= wasted;

        match kind {
            0 => {
                let v = self.read_signed_bits(width)?;
                samples[..count].fill(v);
            }
            1 => {
                for slot in &mut samples[..count] {
                    *slot = self.read_signed_bits(width)?;
                }
            }
            8..=12 | 32..=63 => {
                let order = if kind >= 32 {
                    (kind - 31) as usize
                } else {
                    (kind - 8) as usize
                };
                if order > count {
                    return Err(Error::format("FLAC predictor order exceeds block"));
                }
                for slot in &mut samples[..order] {
                    *slot = self.read_signed_bits(width)?;
                }
                let mut coeff = [0i64; 32];
                let shift: i64;
                if kind >= 32 {
                    let prec_code = self.read_bits(4)? as u32;
                    if prec_code == 15 {
                        return Err(Error::format("Reserved FLAC LPC precision"));
                    }
                    let precision = prec_code + 1;
                    shift = self.read_signed_bits(5)?;
                    if shift < 0 {
                        return Err(Error::format("Negative FLAC LPC shift is forbidden"));
                    }
                    for c in &mut coeff[..order] {
                        *c = self.read_signed_bits(precision)?;
                    }
                } else {
                    const FIXED: [[i64; 4]; 5] = [
                        [0, 0, 0, 0],
                        [1, 0, 0, 0],
                        [2, -1, 0, 0],
                        [3, -3, 1, 0],
                        [4, -6, 4, -1],
                    ];
                    coeff[..order].copy_from_slice(&FIXED[order][..order]);
                    shift = 0;
                }
                self.decode_residual(samples, count, order)?;
                let divisor = 1i64 << (shift as u32);
                for i in order..count {
                    let mut prediction = 0i64;
                    for k in 0..order {
                        prediction =
                            prediction.wrapping_add(coeff[k].wrapping_mul(samples[i - k - 1]));
                    }
                    let pred = if shift > 0 {
                        let q = prediction / divisor;
                        if prediction < 0 && prediction % divisor != 0 {
                            q - 1
                        } else {
                            q
                        }
                    } else {
                        prediction
                    };
                    let reconstructed = samples[i]
                        .checked_add(pred)
                        .ok_or_else(|| Error::format("FLAC reconstructed sample overflows"))?;
                    if !sample_in_range(reconstructed, width) {
                        return Err(Error::format("FLAC reconstructed sample exceeds bit depth"));
                    }
                    samples[i] = reconstructed;
                    if i.trailing_zeros() >= 10 {
                        check_cancelled(self.control)?;
                    }
                }
            }
            _ => return Err(Error::format("Reserved FLAC subframe type")),
        }

        if wasted > 0 {
            let factor = 1i64 << wasted;
            for slot in &mut samples[..count] {
                *slot *= factor;
            }
        }
        Ok(())
    }
}

impl FlacReader {
    /// Open a native raw FLAC file from disk (`exr_flac_open`).
    pub fn open(path: impl AsRef<Path>, control: Option<&Control<'_>>) -> Result<Self> {
        let source = FileSource::open_with_limit(path, i64::MAX as u64)?;
        Self::open_source(Arc::new(source), control)
    }

    /// Open a native raw FLAC stream from a seekable [`ByteSource`]
    /// (`exr_flac_open_source`).
    pub fn open_source(source: Arc<dyn ByteSource>, control: Option<&Control<'_>>) -> Result<Self> {
        if source.size() < 42 {
            return Err(Error::argument("Invalid FLAC source"));
        }
        let mut h = [0u8; 4];
        read_exact_checked(source.as_ref(), 0, &mut h, control, "FLAC")?;
        if &h != b"fLaC" {
            return Err(Error::format("Source is not native FLAC"));
        }

        let mut at = 4u64;
        let mut blocks = 0usize;
        let mut last = false;
        let mut minimum_block = 0usize;
        let mut maximum_block = 0usize;
        let mut maximum_frame = 0u64;
        let mut info = FlacInfo {
            sample_rate: 0,
            channels: 0,
            bits_per_sample: 0,
            frames: 0,
        };
        let mut unknown = false;
        let mut have_seek = false;
        let mut seek = Vec::new();
        let mut seek_last_offset = 0u64;

        while !last {
            blocks += 1;
            if blocks > FLAC_MAX_METADATA_BLOCKS {
                return Err(Error::limit("FLAC metadata block count exceeds budget"));
            }
            read_exact_checked(source.as_ref(), at, &mut h, control, "FLAC")?;
            at += 4;
            last = (h[0] & 0x80) != 0;
            let block_type = h[0] & 0x7f;
            let n = u64::from(be24(&h[1..]));
            if n > source.size() - at {
                return Err(Error::format("FLAC metadata length exceeds source"));
            }
            if at + n > FLAC_MAX_METADATA_BYTES {
                return Err(Error::limit("FLAC metadata length exceeds 64 MiB budget"));
            }
            if block_type == 127
                || (block_type == 0 && (blocks != 1 || n != 34))
                || (blocks == 1 && block_type != 0)
            {
                return Err(Error::format("Invalid FLAC STREAMINFO/metadata order"));
            }
            if block_type == 0 {
                let mut stream = [0u8; 34];
                read_exact_checked(source.as_ref(), at, &mut stream, control, "FLAC")?;
                minimum_block = be16(&stream[0..2]) as usize;
                maximum_block = be16(&stream[2..4]) as usize;
                let min_frame = be24(&stream[4..7]);
                maximum_frame = u64::from(be24(&stream[7..10]));
                let packed = be64(&stream[10..18]);
                info.sample_rate = (packed >> 44) as u32;
                info.channels = ((packed >> 41) & 7) as u32 + 1;
                info.bits_per_sample = ((packed >> 36) & 31) as u32 + 1;
                info.frames = packed & FLAC_MAX_SAMPLE;
                if minimum_block < 16
                    || maximum_block < minimum_block
                    || info.sample_rate == 0
                    || info.bits_per_sample < 4
                    || (min_frame != 0
                        && maximum_frame != 0
                        && u64::from(min_frame) > maximum_frame)
                {
                    return Err(Error::format("Invalid FLAC STREAMINFO fields"));
                }
                unknown = info.frames == 0;
                if unknown {
                    info.frames = UNKNOWN_FRAMES;
                }
            } else if block_type == 3 {
                if have_seek || n % 18 != 0 {
                    return Err(Error::format("Invalid/duplicate FLAC SEEKTABLE"));
                }
                have_seek = true;
                let total = (n / 18) as usize;
                if total > FLAC_MAX_SEEK_POINTS {
                    return Err(Error::limit("FLAC SEEKTABLE exceeds 65536 point budget"));
                }
                if total > 0 {
                    let step = total.div_ceil(FLAC_INDEX);
                    seek.reserve(total.min(FLAC_INDEX));
                    let mut placeholder = false;
                    let mut have_prev = false;
                    let mut prev_sample = 0u64;
                    let mut prev_offset = 0u64;
                    for j in 0..total {
                        let mut entry = [0u8; 18];
                        read_exact_checked(
                            source.as_ref(),
                            at + (j as u64) * 18,
                            &mut entry,
                            control,
                            "FLAC",
                        )?;
                        let sample = be64(&entry[0..8]);
                        let offset = be64(&entry[8..16]);
                        let count = be16(&entry[16..18]);
                        if sample == u64::MAX {
                            placeholder = true;
                            continue;
                        }
                        if placeholder
                            || (have_prev && (sample <= prev_sample || offset <= prev_offset))
                            || count == 0
                            || (count as usize) > maximum_block
                            || (!unknown && sample >= info.frames)
                        {
                            return Err(Error::format("Invalid FLAC seek point order/sample"));
                        }
                        if j % step == 0 {
                            seek.push(FlacPoint {
                                sample,
                                offset,
                                number: u64::from(count),
                            });
                        }
                        seek_last_offset = offset;
                        have_prev = true;
                        prev_sample = sample;
                        prev_offset = offset;
                    }
                }
            }
            at += n;
            poll_control(control, Stage::Read, at, source.size())?;
        }

        if at == source.size() {
            if !unknown {
                return Err(Error::format("Missing FLAC audio frames"));
            }
            info.frames = 0;
            unknown = false;
        }
        let audio_len = source.size() - at;
        if !seek.is_empty() && seek_last_offset >= audio_len {
            return Err(Error::format("FLAC seek offset exceeds audio payload"));
        }
        for pt in &mut seek {
            if pt.offset >= audio_len {
                return Err(Error::format("FLAC seek offset exceeds audio payload"));
            }
            pt.offset += at;
        }

        let start = FlacPoint {
            sample: 0,
            offset: at,
            number: 0,
        };
        Ok(Self {
            source,
            info,
            minimum_block,
            maximum_block,
            maximum_frame,
            index: vec![start],
            seek,
            frontier: start,
            stride: 1,
            samples: Vec::new(),
            unknown,
            strategy: None,
        })
    }

    /// Return the stream format (`exr_flac_format`).
    pub fn format(&self) -> &FlacInfo {
        &self.info
    }

    /// Decode up to `frames` interleaved `f32` frames starting at `first_frame`
    /// (`exr_flac_read`).
    ///
    /// On error or cancellation, `output[..frames * channels]` is zeroed.
    /// Bounded scans may return `Status::Limit` while retaining checkpoints.
    pub fn read(
        &mut self,
        first_frame: u64,
        frames: usize,
        output: &mut [f32],
        control: Option<&Control<'_>>,
    ) -> Result<usize> {
        let channels = self.info.channels as usize;
        let required = frames
            .checked_mul(channels)
            .ok_or_else(|| Error::argument("FLAC read buffer size overflows"))?;
        if first_frame > self.info.frames
            || first_frame > FLAC_MAX_SAMPLE
            || output.len() < required
        {
            return Err(Error::argument("Invalid or undersized FLAC read"));
        }
        if frames > MAX_AUDIO_READ_FRAMES {
            return Err(Error::limit("FLAC read exceeds 65536 frames"));
        }
        output[..required].fill(0.0);

        let result = self.read_inner(first_frame, frames, output, control);
        if result.is_err() {
            output[..required].fill(0.0);
        }
        result
    }

    fn record_point(&mut self, sample: u64, offset: u64, number: u64) {
        if offset <= self.index[self.index.len() - 1].offset || !number.is_multiple_of(self.stride)
        {
            return;
        }
        if self.index.len() == FLAC_INDEX {
            let mut next = Vec::with_capacity(FLAC_INDEX);
            next.push(self.index[0]);
            for i in 1..(FLAC_INDEX / 2) {
                next.push(self.index[i * 2]);
            }
            self.index = next;
            self.stride *= 2;
            if !number.is_multiple_of(self.stride) {
                return;
            }
        }
        self.index.push(FlacPoint {
            sample,
            offset,
            number,
        });
    }

    fn decode_frame(
        &mut self,
        offset: u64,
        work_start: u64,
        control: Option<&Control<'_>>,
    ) -> Result<FlacFrame> {
        let mut br = BitReader::new(self.source.as_ref(), offset, work_start, control);
        let mut frame = br.parse_header(&self.info, self.maximum_block)?;
        let channels = self.info.channels as usize;
        let needed = frame.count * channels;
        if self.samples.len() < needed {
            self.samples.resize(needed, 0);
        }
        for c in 0..channels {
            let mut width = self.info.bits_per_sample;
            if (frame.assignment == 8 && c == 1)
                || (frame.assignment == 9 && c == 0)
                || (frame.assignment == 10 && c == 1)
            {
                width += 1;
            }
            let slice = &mut self.samples[c * frame.count..(c + 1) * frame.count];
            br.decode_subframe(slice, frame.count, width)?;
        }
        if br.left > 0 {
            let pad = br.read_bits(u32::from(br.left))?;
            if pad != 0 {
                return Err(Error::format("Nonzero FLAC frame padding"));
            }
        }
        let _ = br.next_byte()?;
        let _ = br.next_byte()?;
        if br.crc16 != 0 {
            return Err(Error::format("FLAC frame CRC mismatch"));
        }
        if self.maximum_frame != 0 && br.at - offset > self.maximum_frame {
            return Err(Error::format("FLAC frame exceeds declared maximum size"));
        }
        frame.next = br.at;
        if frame.assignment >= 8 {
            let (left, right_all) = self.samples.split_at_mut(frame.count);
            let right = &mut right_all[..frame.count];
            for i in 0..frame.count {
                let a = left[i];
                let d = right[i];
                match frame.assignment {
                    8 => right[i] = a - d,
                    9 => left[i] = a + d,
                    _ => {
                        let twice = a * 2 + (d & 1);
                        left[i] = i64::midpoint(twice, d);
                        right[i] = (twice - d) / 2;
                    }
                }
                if !sample_in_range(left[i], self.info.bits_per_sample)
                    || !sample_in_range(right[i], self.info.bits_per_sample)
                {
                    return Err(Error::format("Invalid FLAC stereo reconstruction"));
                }
            }
        }
        check_cancelled(control)?;
        Ok(frame)
    }

    fn read_inner(
        &mut self,
        first_frame: u64,
        requested: usize,
        output: &mut [f32],
        control: Option<&Control<'_>>,
    ) -> Result<usize> {
        check_cancelled(control)?;
        if requested == 0 || first_frame == self.info.frames {
            poll_control(control, Stage::Read, 0, 0)?;
            return Ok(0);
        }

        let mut i = 1usize;
        while i < self.index.len() && self.index[i].sample <= first_frame {
            i += 1;
        }
        let mut sample = self.index[i - 1].sample;
        let mut offset = self.index[i - 1].offset;
        let mut work_start = offset;
        let mut number = self.index[i - 1].number;
        let mut seek_block = 0usize;

        if self.frontier.sample <= first_frame && self.frontier.sample > sample {
            sample = self.frontier.sample;
            offset = self.frontier.offset;
            work_start = offset;
            number = self.frontier.number;
        }
        for pt in &self.seek {
            if pt.sample > first_frame {
                break;
            }
            if pt.sample > sample {
                sample = pt.sample;
                offset = pt.offset;
                work_start = offset;
                number = u64::MAX;
                seek_block = pt.number as usize;
            }
        }

        let channels = self.info.channels as usize;
        let scale = 2.0_f64.powi(1 - self.info.bits_per_sample.cast_signed());
        let source_size = self.source.size();
        let mut done = 0usize;
        let mut work = 0u64;
        let mut prior = 0usize;

        while done < requested {
            if offset == source_size {
                if !self.unknown && sample != self.info.frames {
                    return Err(Error::format("FLAC ends before declared sample count"));
                }
                self.unknown = false;
                self.info.frames = sample;
                break;
            }
            if work >= FLAC_WORK_FRAMES {
                return Err(Error::limit(
                    "FLAC seek exceeds 16M sample scan budget; retry continues from verified index",
                ));
            }
            poll_control(control, Stage::Read, done as u64, requested as u64)?;
            let frame = self.decode_frame(offset, work_start, control)?;
            if number == u64::MAX {
                number = if frame.variable {
                    sample / self.maximum_block as u64
                } else {
                    frame.number
                };
            }
            if frame.first != sample
                || (!frame.variable && frame.number != number)
                || self.strategy.is_some_and(|s| s != frame.variable)
                || (seek_block != 0 && frame.count != seek_block)
                || (prior != 0 && prior != self.maximum_block && !frame.variable)
            {
                return Err(Error::format("Noncontiguous FLAC frame sequence"));
            }
            self.strategy = Some(frame.variable);
            seek_block = 0;
            prior = frame.count;
            let end = sample + frame.count as u64;
            if end > FLAC_MAX_SAMPLE
                || (!self.unknown && end > self.info.frames)
                || (frame.count < self.minimum_block && frame.next != source_size)
            {
                return Err(Error::format(
                    "FLAC frame exceeds declared sample/block count",
                ));
            }
            if !self.unknown && end == self.info.frames && frame.next != source_size {
                return Err(Error::format(
                    "Trailing FLAC frames or bytes after declared samples",
                ));
            }
            if !self.unknown && frame.next == source_size && end != self.info.frames {
                return Err(Error::format(
                    "FLAC EOF disagrees with declared sample count",
                ));
            }
            self.record_point(sample, offset, number);
            if end > self.frontier.sample {
                self.frontier = FlacPoint {
                    sample: end,
                    offset: frame.next,
                    number: number + 1,
                };
            }
            work += frame.count as u64;
            if first_frame + done as u64 >= sample && first_frame + (done as u64) < end {
                let begin = (first_frame + done as u64 - sample) as usize;
                let n = (frame.count - begin).min(requested - done);
                for k in 0..n {
                    let out_base = (done + k) * channels;
                    for c in 0..channels {
                        output[out_base + c] =
                            (self.samples[c * frame.count + begin + k] as f64 * scale) as f32;
                    }
                }
                done += n;
            }
            sample = end;
            offset = frame.next;
            number += 1;
            if offset == source_size && self.unknown {
                self.unknown = false;
                self.info.frames = sample;
            }
            if sample == self.info.frames {
                break;
            }
        }
        poll_control(control, Stage::Read, done as u64, done as u64)?;
        Ok(done)
    }
}
