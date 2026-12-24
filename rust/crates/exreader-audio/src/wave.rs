// SPDX-License-Identifier: MIT

//! Native RIFF/WAVE random-access PCM decoder mirroring `exr_wave_*` in
//! `include/exr/audio.h` and `src/wave.c`.

use std::path::Path;
use std::sync::Arc;

use exreader_core::error::{Control, Error, Result, Stage, check_cancelled, poll_control};
use exreader_core::source::{ByteSource, FileSource};

/// Maximum sample frames returned per [`WaveReader::read`] call.
pub const MAX_AUDIO_READ_FRAMES: usize = 65_536;
const MAX_WAVE_CHUNKS: usize = 1_000_000;
const EXTENSIBLE_GUID_TAIL: [u8; 12] = [0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];

/// Format description for a WAVE stream (`exr_wave_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveInfo {
    /// Sampling rate in Hz (`1..=768_000`).
    pub sample_rate: u32,
    /// Interleaved channel count (`1..=32`).
    pub channels: u32,
    /// Container bits per sample (`8`, `16`, `24`, `32`, or `64` for float).
    pub bits_per_sample: u32,
    /// Significant bits per sample (`1..=bits_per_sample`).
    pub valid_bits: u32,
    /// Channel position bitmask (`0` when unspecified).
    pub channel_mask: u32,
    /// Total sample frames in the `data` chunk.
    pub frames: u64,
    /// True when IEEE-754 floating-point samples.
    pub floating: bool,
}

/// Native RIFF/WAVE random-access PCM decoder (`exr_wave`).
pub struct WaveReader {
    source: Arc<dyn ByteSource>,
    info: WaveInfo,
    data_offset: u64,
    alignment: u32,
}

fn le16(p: &[u8]) -> u32 {
    u32::from(p[0]) | (u32::from(p[1]) << 8)
}

fn le32(p: &[u8]) -> u32 {
    le16(p) | (le16(&p[2..]) << 16)
}

pub(crate) fn read_exact_checked(
    source: &dyn ByteSource,
    offset: u64,
    out: &mut [u8],
    control: Option<&Control<'_>>,
    label: &str,
) -> Result<()> {
    if offset > source.size() || (out.len() as u64) > source.size() - offset {
        return Err(Error::format(format!("{label} exceeds source")));
    }
    let mut done = 0usize;
    while done < out.len() {
        check_cancelled(control)?;
        let got = source.read_at(offset + done as u64, &mut out[done..])?;
        if got == 0 || got > out.len() - done {
            return Err(Error::io(format!(
                "{label} source returned an invalid/short read"
            )));
        }
        done += got;
    }
    Ok(())
}

fn parse_format(buf: &[u8], chunk_size: usize) -> Result<(WaveInfo, u32)> {
    let mut tag = le16(buf);
    let channels = le16(&buf[2..]);
    let sample_rate = le32(&buf[4..]);
    let byte_rate = le32(&buf[8..]);
    let align = le16(&buf[12..]);
    let bits = le16(&buf[14..]);
    let mut valid = bits;
    let mut mask = 0u32;

    if tag == 65_534 {
        if chunk_size < 40 {
            return Err(Error::format("Unsupported/invalid extensible WAVE format"));
        }
        let cb_size = le16(&buf[16..]);
        if cb_size < 22 || 18u32.saturating_add(cb_size) > chunk_size as u32 {
            return Err(Error::format("Unsupported/invalid extensible WAVE format"));
        }
        if buf[28..40] != EXTENSIBLE_GUID_TAIL {
            return Err(Error::format("Unsupported/invalid extensible WAVE format"));
        }
        tag = le32(&buf[24..]);
        valid = le16(&buf[18..]);
        mask = le32(&buf[20..]);
        if mask != 0 && mask.count_ones() != channels {
            return Err(Error::format("WAVE channel mask/count disagree"));
        }
    }

    let valid_combo = if tag == 1 {
        matches!(bits, 8 | 16 | 24 | 32)
    } else if tag == 3 {
        matches!(bits, 32 | 64) && valid == bits
    } else {
        false
    };
    if !valid_combo
        || channels == 0
        || channels > 32
        || sample_rate == 0
        || sample_rate > 768_000
        || valid == 0
        || valid > bits
        || align != channels * (bits / 8)
        || u64::from(sample_rate) * u64::from(align) != u64::from(byte_rate)
    {
        return Err(Error::format("Unsupported/invalid WAVE PCM format"));
    }
    Ok((
        WaveInfo {
            sample_rate,
            channels,
            bits_per_sample: bits,
            valid_bits: valid,
            channel_mask: mask,
            frames: 0,
            floating: tag == 3,
        },
        align,
    ))
}

fn decode_sample(bytes: &[u8], info: &WaveInfo) -> Result<f32> {
    let mut bits = 0u64;
    for (k, &b) in bytes.iter().enumerate() {
        bits |= u64::from(b) << (8 * k);
    }
    let value = if info.floating {
        let v = if bytes.len() == 4 {
            f64::from(f32::from_bits(bits as u32))
        } else {
            f64::from_bits(bits)
        };
        if !v.is_finite() {
            return Err(Error::format("Non-finite WAVE floating sample"));
        }
        v.clamp(-1.0, 1.0)
    } else if bytes.len() == 1 {
        let shifted = bits >> (8 - info.valid_bits);
        let half = 2.0_f64.powi(info.valid_bits.cast_signed() - 1);
        (shifted as f64 - half) / half
    } else {
        let mut integer = bits.cast_signed();
        if (bits & (1u64 << (info.bits_per_sample - 1))) != 0 {
            integer -= 1i64 << info.bits_per_sample;
        }
        let drop_bits = (info.bits_per_sample - info.valid_bits).cast_signed();
        let scaled = (integer as f64) * 2.0_f64.powi(-drop_bits);
        scaled.floor() / 2.0_f64.powi(info.valid_bits.cast_signed() - 1)
    };
    Ok(value as f32)
}

impl WaveReader {
    /// Open a RIFF/WAVE file from disk (`exr_wave_open`).
    pub fn open(path: impl AsRef<Path>, control: Option<&Control<'_>>) -> Result<Self> {
        let source = FileSource::open_with_limit(path, u64::from(u32::MAX) + 8)?;
        Self::open_source(Arc::new(source), control)
    }

    /// Open a RIFF/WAVE stream from a seekable [`ByteSource`]
    /// (`exr_wave_open_source`).
    pub fn open_source(source: Arc<dyn ByteSource>, control: Option<&Control<'_>>) -> Result<Self> {
        if source.size() < 12 {
            return Err(Error::argument("Invalid WAVE source"));
        }
        let mut header = [0u8; 12];
        read_exact_checked(source.as_ref(), 0, &mut header, control, "WAVE")?;
        if &header[..4] != b"RIFF" || &header[8..12] != b"WAVE" {
            return Err(Error::format("Source is not little-endian RIFF/WAVE"));
        }
        let end = u64::from(le32(&header[4..])) + 8;
        if end < 12 || end > source.size() {
            return Err(Error::format("Invalid WAVE RIFF length"));
        }

        let mut at = 12u64;
        let mut chunks = 0usize;
        let mut info: Option<WaveInfo> = None;
        let mut alignment = 0u32;
        let mut data_offset = 0u64;
        let mut data_size = 0u64;
        let mut have_data = false;

        while at < end {
            chunks += 1;
            if chunks > MAX_WAVE_CHUNKS {
                return Err(Error::limit("WAVE chunk count exceeds budget"));
            }
            if end - at < 8 {
                return Err(Error::format("Truncated WAVE chunk header"));
            }
            let mut chunk = [0u8; 8];
            read_exact_checked(source.as_ref(), at, &mut chunk, control, "WAVE")?;
            let n = u64::from(le32(&chunk[4..]));
            at += 8;
            if n > end - at {
                return Err(Error::format("WAVE chunk exceeds RIFF length"));
            }
            let next = at + n + (n & 1);
            if next > end {
                return Err(Error::format("Missing WAVE chunk padding"));
            }
            if &chunk[..4] == b"fmt " {
                if info.is_some() || n < 16 {
                    return Err(Error::format("Invalid/duplicate WAVE format chunk"));
                }
                let mut fmt_buf = [0u8; 40];
                let to_read = (n as usize).min(fmt_buf.len());
                read_exact_checked(
                    source.as_ref(),
                    at,
                    &mut fmt_buf[..to_read],
                    control,
                    "WAVE",
                )?;
                let (parsed, align) = parse_format(&fmt_buf, n as usize)?;
                info = Some(parsed);
                alignment = align;
            } else if &chunk[..4] == b"data" {
                if have_data {
                    return Err(Error::format("Multiple WAVE data chunks are not supported"));
                }
                have_data = true;
                data_offset = at;
                data_size = n;
            }
            at = next;
        }

        let Some(mut info) = info else {
            return Err(Error::format("Missing/misaligned WAVE PCM payload"));
        };
        if !have_data || !data_size.is_multiple_of(u64::from(alignment)) {
            return Err(Error::format("Missing/misaligned WAVE PCM payload"));
        }
        check_cancelled(control)?;
        info.frames = data_size / u64::from(alignment);
        Ok(Self {
            source,
            info,
            data_offset,
            alignment,
        })
    }

    /// Return the validated stream format (`exr_wave_format`).
    pub fn format(&self) -> &WaveInfo {
        &self.info
    }

    /// Decode up to `frames` interleaved `f32` frames starting at `first_frame`
    /// (`exr_wave_read`).
    ///
    /// On error or cancellation, `output[..frames * channels]` is zeroed.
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
            .ok_or_else(|| Error::argument("WAVE read buffer size overflows"))?;
        if first_frame > self.info.frames || output.len() < required {
            return Err(Error::argument("Invalid or undersized WAVE read"));
        }
        if frames > MAX_AUDIO_READ_FRAMES {
            return Err(Error::limit("WAVE read exceeds 65536 frames"));
        }
        output[..required].fill(0.0);

        let count = (self.info.frames - first_frame).min(frames as u64) as usize;
        let result = self.read_inner(first_frame, count, output, control);
        if result.is_err() {
            output[..required].fill(0.0);
        }
        result
    }

    fn read_inner(
        &self,
        first_frame: u64,
        count: usize,
        output: &mut [f32],
        control: Option<&Control<'_>>,
    ) -> Result<usize> {
        check_cancelled(control)?;
        let align = self.alignment as usize;
        let channels = self.info.channels as usize;
        let sample_bytes = (self.info.bits_per_sample / 8) as usize;
        let mut buffer = [0u8; 4096];
        let mut done = 0usize;

        while done < count {
            let chunk_frames = (buffer.len() / align).min(count - done);
            poll_control(control, Stage::Read, done as u64, count as u64)?;
            let offset = self.data_offset + (first_frame + done as u64) * (align as u64);
            let byte_len = chunk_frames * align;
            read_exact_checked(
                self.source.as_ref(),
                offset,
                &mut buffer[..byte_len],
                control,
                "WAVE",
            )?;
            let base = done * channels;
            for i in 0..(chunk_frames * channels) {
                let start = i * sample_bytes;
                output[base + i] = decode_sample(&buffer[start..start + sample_bytes], &self.info)?;
            }
            done += chunk_frames;
        }
        poll_control(control, Stage::Read, count as u64, count as u64)?;
        Ok(count)
    }
}
