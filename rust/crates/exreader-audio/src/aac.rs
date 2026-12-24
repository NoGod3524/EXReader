// SPDX-License-Identifier: MIT

//! ADTS AAC decoder mirroring `exr_aac_*` in `include/exr/audio.h` and
//! `src/aac.c`.
//!
//! When feature `aac` is enabled (default), frames are decoded via pure-Rust
//! `rusty_aac` (Apache-2.0, scalar safe build with `default-features = false`,
//! supporting AAC-LC, HE-AAC v1 SBR, and HE-AAC v2 PS). When `aac` is disabled
//! (matching C's default `EXR_ENABLE_AAC=OFF`), `aac_available()` returns
//! `false` and opens return `Status::Format`.

use std::path::Path;
use std::sync::Arc;

use exreader_core::error::{Control, Error, Result};
use exreader_core::source::ByteSource;

/// Format description for an ADTS AAC stream (`exr_aac_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AacInfo {
    /// Sampling rate in Hz.
    pub sample_rate: u32,
    /// Channel count (`1..=8`).
    pub channels: u32,
    /// Total PCM sample frames, or [`crate::flac::UNKNOWN_FRAMES`] until verified EOF.
    pub frames: u64,
}

/// Report whether the AAC codec feature is compiled in (`exr_aac_available`).
pub const fn aac_available() -> bool {
    cfg!(feature = "aac")
}

#[cfg(feature = "aac")]
mod enabled {
    use std::path::Path;
    use std::sync::Arc;

    use exreader_core::error::{Control, Error, Result, Stage, check_cancelled, poll_control};
    use exreader_core::source::{ByteSource, FileSource};
    use rusty_aac::AacDecoder;

    use super::AacInfo;
    use crate::flac::UNKNOWN_FRAMES;
    use crate::wave::{MAX_AUDIO_READ_FRAMES, read_exact_checked};

    const AAC_WORK_SAMPLES: u64 = 16_777_216;
    const AAC_WORK_BYTES: u64 = 268_435_456;

    #[derive(Debug, Clone, Copy, Default)]
    struct AdtsHeader {
        size: usize,
        rate: u32,
        channels: u32,
        profile: u8,
    }

    fn parse_adts(p: &[u8]) -> Option<AdtsHeader> {
        const RATES: [u32; 13] = [
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
            8_000, 7_350,
        ];
        if p.len() < 7 {
            return None;
        }
        let rate_idx = ((p[2] >> 2) & 15) as usize;
        let chan_cfg = ((p[2] & 1) << 2) | (p[3] >> 6);
        if p[0] != 0xff
            || (p[1] & 0xf6) != 0xf0
            || rate_idx >= 13
            || chan_cfg == 0
            || (p[6] & 3) != 0
        {
            return None;
        }
        let header = if (p[1] & 1) != 0 { 7 } else { 9 };
        let size =
            (usize::from(p[3] & 3) << 11) | (usize::from(p[4]) << 3) | usize::from(p[5] >> 5);
        if size <= header {
            return None;
        }
        Some(AdtsHeader {
            size,
            rate: RATES[rate_idx],
            channels: if chan_cfg == 7 {
                8
            } else {
                u32::from(chan_cfg)
            },
            profile: (p[2] >> 6) + 1,
        })
    }

    fn strip_range(s: &dyn ByteSource, control: Option<&Control<'_>>) -> Result<(u64, u64)> {
        let mut begin = 0u64;
        let mut end = s.size();
        let mut h = [0u8; 10];
        let mut count = 0u32;
        while end - begin >= 10 {
            read_exact_checked(s, begin, &mut h, control, "AAC")?;
            if &h[..3] != b"ID3" {
                break;
            }
            count += 1;
            if count > 64 {
                return Err(Error::limit("AAC ID3 count exceeds 64"));
            }
            let ver = h[3];
            if !(2..=4).contains(&ver) || h[4] == 255 {
                return Err(Error::format("Invalid AAC ID3 version"));
            }
            let mask = match ver {
                2 => 63u8,
                3 => 31u8,
                _ => 15u8,
            };
            if (h[5] & mask) != 0 {
                return Err(Error::format("Reserved AAC ID3 flags"));
            }
            let mut size = 0u64;
            for &b in &h[6..10] {
                if (b & 0x80) != 0 {
                    return Err(Error::format("Invalid AAC ID3 synchsafe size"));
                }
                size = (size << 7) | u64::from(b);
            }
            let footer = ver == 4 && (h[5] & 16) != 0;
            size += 10 + if footer { 10 } else { 0 };
            if size > end - begin {
                return Err(Error::format("AAC ID3 exceeds source"));
            }
            if begin + size > 67_108_864 {
                return Err(Error::limit("AAC leading metadata exceeds 64 MiB"));
            }
            if footer {
                let mut f = [0u8; 10];
                read_exact_checked(s, begin + size - 10, &mut f, control, "AAC")?;
                if &f[..3] != b"3DI" || f[3..10] != h[3..10] {
                    return Err(Error::format("Invalid AAC ID3 footer"));
                }
            }
            begin += size;
        }
        if end - begin >= 128 {
            read_exact_checked(s, end - 128, &mut h[..3], control, "AAC")?;
            if &h[..3] == b"TAG" {
                end -= 128;
            }
        }
        Ok((begin, end))
    }

    fn find_first_adts(
        s: &dyn ByteSource,
        begin: &mut u64,
        end: u64,
        control: Option<&Control<'_>>,
    ) -> Result<AdtsHeader> {
        let initial = *begin;
        let mut buffer = vec![0u8; 4_096 + 8_198];
        while *begin < end && *begin - initial < 65_536 {
            let n = (end - *begin).min(buffer.len() as u64) as usize;
            let remaining = (65_536 - (*begin - initial)) as usize;
            let mut limit = n.min(4_096);
            if limit > remaining + 6 {
                limit = remaining + 6;
            }
            read_exact_checked(s, *begin, &mut buffer[..n], control, "AAC")?;
            let mut i = 0usize;
            while i + 7 <= limit {
                if let Some(h) = parse_adts(&buffer[i..])
                    && (h.size as u64) <= end - (*begin + i as u64)
                {
                    let after = i + h.size;
                    if *begin + after as u64 == end
                        || (after + 7 <= n
                            && parse_adts(&buffer[after..]).is_some_and(|nx| {
                                nx.rate == h.rate
                                    && nx.channels == h.channels
                                    && nx.profile == h.profile
                            }))
                    {
                        *begin += i as u64;
                        return Ok(h);
                    }
                }
                i += 1;
            }
            *begin += if limit >= 7 {
                (limit - 6) as u64
            } else {
                limit as u64
            };
        }
        Err(Error::format("No supported ADTS AAC stream within 64 KiB"))
    }

    /// ADTS AAC decoder backed by pure-Rust `rusty_aac` (`exr_aac`).
    pub struct AacReader {
        source: Arc<dyn ByteSource>,
        info: AacInfo,
        decoder: AacDecoder,
        begin: u64,
        end: u64,
        offset: u64,
        position: u64,
        cache_first: u64,
        cache: Vec<f32>,
        initial: AdtsHeader,
        dirty: bool,
    }

    impl AacReader {
        /// Open an ADTS AAC file from disk (`exr_aac_open`).
        pub fn open(path: impl AsRef<Path>, control: Option<&Control<'_>>) -> Result<Self> {
            let source = FileSource::open_with_limit(path, i64::MAX as u64)?;
            Self::open_source(Arc::new(source), control)
        }

        /// Open an ADTS AAC stream from a seekable [`ByteSource`]
        /// (`exr_aac_open_source`).
        pub fn open_source(
            source: Arc<dyn ByteSource>,
            control: Option<&Control<'_>>,
        ) -> Result<Self> {
            if source.size() < 7 {
                return Err(Error::argument("Invalid ADTS AAC source"));
            }
            let (mut begin, end) = strip_range(source.as_ref(), control)?;
            let initial = find_first_adts(source.as_ref(), &mut begin, end, control)?;
            let mut reader = Self {
                source,
                info: AacInfo {
                    sample_rate: 0,
                    channels: 0,
                    frames: UNKNOWN_FRAMES,
                },
                decoder: AacDecoder::new(),
                begin,
                end,
                offset: begin,
                position: 0,
                cache_first: 0,
                cache: Vec::new(),
                initial,
                dirty: true,
            };
            reader.restart(control)?;
            poll_control(control, Stage::Read, reader.offset, reader.source.size())?;
            Ok(reader)
        }

        /// Return the stream format (`exr_aac_format`).
        pub fn format(&self) -> &AacInfo {
            &self.info
        }

        /// Decode up to `frames` interleaved `f32` frames starting at
        /// `first_frame` (`exr_aac_read`).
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
                .ok_or_else(|| Error::argument("AAC read buffer size overflows"))?;
            if first_frame > self.info.frames
                || first_frame > u64::MAX - 65_536
                || output.len() < required
            {
                return Err(Error::argument("Invalid or undersized AAC read"));
            }
            if frames > MAX_AUDIO_READ_FRAMES {
                return Err(Error::limit("AAC read exceeds 65536 sample frames"));
            }
            output[..required].fill(0.0);

            let result = self.read_inner(first_frame, frames, output, control);
            if result.is_err() {
                output[..required].fill(0.0);
            }
            result
        }

        fn decode_packet(
            decoder: &mut AacDecoder,
            expected_rate: u32,
            expected_channels: u32,
            bytes: &[u8],
        ) -> Result<(u32, u32, Vec<f32>)> {
            let frame = decoder
                .decode(bytes, None)
                .map_err(|err| Error::format(format!("AAC decoder: {err}")))?;
            let rate = frame.sample_rate;
            let channels = u32::from(frame.channels);
            let samples = frame.samples;
            if channels == 0
                || channels > 8
                || samples.is_empty()
                || samples.len() % channels as usize != 0
                || samples.len() / channels as usize > 2_048
                || rate == 0
                || rate > 192_000
            {
                return Err(Error::format("Invalid/unsupported decoded AAC frame"));
            }
            if expected_rate != 0 && (rate != expected_rate || channels != expected_channels) {
                return Err(Error::format("AAC output format changes within stream"));
            }
            if samples.iter().any(|s| !s.is_finite()) {
                return Err(Error::format("AAC decoder produced nonfinite audio"));
            }
            Ok((rate, channels, samples))
        }

        fn restart(&mut self, control: Option<&Control<'_>>) -> Result<()> {
            let mut bytes = vec![0u8; self.initial.size];
            read_exact_checked(self.source.as_ref(), self.begin, &mut bytes, control, "AAC")?;
            let mut decoder = AacDecoder::new();
            let (rate, channels, samples) = Self::decode_packet(
                &mut decoder,
                self.info.sample_rate,
                self.info.channels,
                &bytes,
            )?;
            check_cancelled(control)?;
            let count = (samples.len() / channels as usize) as u64;
            self.decoder = decoder;
            self.info.sample_rate = rate;
            self.info.channels = channels;
            self.cache = samples;
            self.cache_first = 0;
            self.position = count;
            self.offset = self.begin + self.initial.size as u64;
            self.dirty = false;
            if self.offset == self.end {
                self.info.frames = self.position;
            }
            Ok(())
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
            if self.dirty || first_frame < self.cache_first {
                self.restart(control)?;
            }
            let channels = self.info.channels as usize;
            let start = self.offset;
            let mut done = 0usize;
            let mut work = 0u64;
            let mut bytes = vec![0u8; 8_191];

            while done < requested {
                let target = first_frame + done as u64;
                if target >= self.cache_first && target < self.position {
                    let begin = (target - self.cache_first) as usize;
                    let n = ((self.position - target) as usize).min(requested - done);
                    let src = begin * channels;
                    let dst = done * channels;
                    let len = n * channels;
                    output[dst..dst + len].copy_from_slice(&self.cache[src..src + len]);
                    done += n;
                    if done == requested {
                        break;
                    }
                }
                if self.offset == self.end {
                    self.info.frames = self.position;
                    break;
                }
                if work >= AAC_WORK_SAMPLES || self.offset - start >= AAC_WORK_BYTES {
                    return Err(Error::limit(
                        "AAC accurate replay budget exhausted; retry retains decoder progress",
                    ));
                }
                poll_control(control, Stage::Read, done as u64, requested as u64)?;
                if self.end - self.offset < 7 {
                    return Err(Error::format("Trailing or truncated ADTS AAC header"));
                }
                read_exact_checked(
                    self.source.as_ref(),
                    self.offset,
                    &mut bytes[..7],
                    control,
                    "AAC",
                )?;
                let Some(h) = parse_adts(&bytes[..7]) else {
                    return Err(Error::format(
                        "Invalid/truncated or changing ADTS AAC format",
                    ));
                };
                if h.rate != self.initial.rate
                    || h.channels != self.initial.channels
                    || h.profile != self.initial.profile
                    || (h.size as u64) > self.end - self.offset
                {
                    return Err(Error::format(
                        "Invalid/truncated or changing ADTS AAC format",
                    ));
                }
                read_exact_checked(
                    self.source.as_ref(),
                    self.offset + 7,
                    &mut bytes[7..h.size],
                    control,
                    "AAC",
                )?;
                let decoded = Self::decode_packet(
                    &mut self.decoder,
                    self.info.sample_rate,
                    self.info.channels,
                    &bytes[..h.size],
                );
                let (_, _, samples) = match decoded {
                    Ok(v) => v,
                    Err(e) => {
                        self.dirty = true;
                        return Err(e);
                    }
                };
                let count = (samples.len() / channels) as u64;
                if self.position > u64::MAX - count {
                    self.dirty = true;
                    return Err(Error::limit("AAC PCM frame count exceeds 64 bits"));
                }
                self.cache = samples;
                self.cache_first = self.position;
                self.position += count;
                self.offset += h.size as u64;
                work += count;
                if self.offset == self.end {
                    self.info.frames = self.position;
                }
            }
            poll_control(control, Stage::Read, done as u64, done as u64)?;
            Ok(done)
        }
    }
}

#[cfg(feature = "aac")]
pub use enabled::AacReader;

/// Disabled AAC reader handle retained when feature `aac` is off.
#[cfg(not(feature = "aac"))]
pub struct AacReader {
    _never: DisabledAac,
}

#[cfg(not(feature = "aac"))]
enum DisabledAac {}

#[cfg(not(feature = "aac"))]
impl AacReader {
    /// Returns `Status::Format` because feature `aac` is disabled.
    pub fn open(_path: impl AsRef<Path>, _control: Option<&Control<'_>>) -> Result<Self> {
        Err(Error::format("AAC codec was disabled at build time"))
    }

    /// Returns `Status::Format` because feature `aac` is disabled.
    pub fn open_source(
        _source: Arc<dyn ByteSource>,
        _control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Err(Error::format("AAC codec was disabled at build time"))
    }

    /// Return the stream format (`exr_aac_format`). Unreachable when feature
    /// `aac` is disabled because no reader handle can be constructed.
    pub fn format(&self) -> &AacInfo {
        match self._never {}
    }

    /// Returns `Status::Argument` because no decoder is active.
    pub fn read(
        &mut self,
        _first_frame: u64,
        _frames: usize,
        _output: &mut [f32],
        _control: Option<&Control<'_>>,
    ) -> Result<usize> {
        match self._never {}
    }
}

#[cfg(feature = "aac")]
const _: fn() = || {
    let _ = (
        std::any::type_name::<Control<'_>>(),
        std::any::type_name::<Error>,
        std::any::type_name::<Result<()>>,
        std::any::type_name::<Arc<dyn ByteSource>>,
        std::any::type_name::<&Path>,
    );
};
