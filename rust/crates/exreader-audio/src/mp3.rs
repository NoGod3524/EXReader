// SPDX-License-Identifier: MIT

//! MPEG-1/2/2.5 Layer III (MP3) decoder mirroring `exr_mp3_*` in
//! `include/exr/audio.h` and `src/mp3.c`.
//!
//! When feature `mp3` is enabled (default), Layer III frames are decoded via
//! pure-Rust `symphonia` (MPL-2.0) while ID3v2/ID3v1/APEv2 tag stripping,
//! 64 KiB sync scanning, Xing/Info/LAME gapless metadata, and bounded seek
//! checkpoints are implemented natively to preserve exact EXReader semantics.
//! With `mp3` disabled, `mp3_available()` returns `false` and opens return
//! `Status::Format`.

use std::path::Path;
use std::sync::Arc;

use exreader_core::error::{Control, Error, Result};
use exreader_core::source::ByteSource;

/// Format description for an MP3 stream (`exr_mp3_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mp3Info {
    /// Sampling rate in Hz.
    pub sample_rate: u32,
    /// Channel count (`1` or `2`).
    pub channels: u32,
    /// Total gapless sample frames, or [`crate::flac::UNKNOWN_FRAMES`] until verified EOF.
    pub frames: u64,
}

/// Report whether the MP3 codec feature is compiled in (`exr_mp3_available`).
pub const fn mp3_available() -> bool {
    cfg!(feature = "mp3")
}

#[cfg(feature = "mp3")]
mod enabled {
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::Arc;

    use exreader_core::error::{Control, Error, Result, Stage, check_cancelled, poll_control};
    use exreader_core::source::{ByteSource, FileSource};
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{CODEC_TYPE_MP3, CodecParameters, Decoder, DecoderOptions};
    use symphonia::core::formats::Packet;

    use super::Mp3Info;
    use crate::flac::UNKNOWN_FRAMES;
    use crate::wave::{MAX_AUDIO_READ_FRAMES, read_exact_checked};

    const MP3_POINTS: usize = 128;
    const MP3_WARMUP_FRAMES: usize = 8;
    const MP3_WORK_SAMPLES: u64 = 16_777_216;
    const MP3_WORK_BYTES: u64 = 268_435_456;

    #[derive(Clone)]
    struct Mp3Point {
        offset: u64,
        frame: u64,
        warmup: Vec<Vec<u8>>,
    }

    #[derive(Debug, Clone, Copy, Default)]
    struct Mp3Header {
        size: usize,
        rate: u32,
        channels: u32,
        samples: usize,
    }

    fn be32(p: &[u8]) -> u32 {
        (u32::from(p[0]) << 24) | (u32::from(p[1]) << 16) | (u32::from(p[2]) << 8) | u32::from(p[3])
    }

    fn le32(p: &[u8]) -> u32 {
        u32::from(p[0]) | (u32::from(p[1]) << 8) | (u32::from(p[2]) << 16) | (u32::from(p[3]) << 24)
    }

    fn parse_header(p: &[u8]) -> Option<Mp3Header> {
        const RATES: [u32; 3] = [44_100, 48_000, 32_000];
        const BITRATES: [[u32; 16]; 2] = [
            [
                0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
            ],
            [
                0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
            ],
        ];
        if p.len() < 4 {
            return None;
        }
        let version = (p[1] >> 3) & 3;
        let rate_idx = ((p[2] >> 2) & 3) as usize;
        let bitrate_idx = (p[2] >> 4) as usize;
        if p[0] != 0xff
            || (p[1] & 0xe0) != 0xe0
            || version == 1
            || (p[1] & 6) != 2
            || rate_idx == 3
            || bitrate_idx == 0
            || bitrate_idx == 15
            || (p[3] & 3) == 2
        {
            return None;
        }
        let shift = if version == 3 {
            0
        } else if version == 2 {
            1
        } else {
            2
        };
        let rate = RATES[rate_idx] >> shift;
        let channels = if (p[3] >> 6) == 3 { 1 } else { 2 };
        let samples = if version == 3 { 1_152 } else { 576 };
        let coeff = if version == 3 { 144_000u32 } else { 72_000u32 };
        let pad = u32::from((p[2] >> 1) & 1);
        let size = (coeff * BITRATES[usize::from(version == 3)][bitrate_idx] / rate + pad) as usize;
        if !(4..=1_441).contains(&size) {
            return None;
        }
        Some(Mp3Header {
            size,
            rate,
            channels,
            samples,
        })
    }

    fn strip_tags(s: &dyn ByteSource, control: Option<&Control<'_>>) -> Result<(u64, u64)> {
        let mut begin = 0u64;
        let mut end = s.size();
        let mut buf = [0u8; 32];
        let mut tags = 0u32;

        while end - begin >= 10 {
            read_exact_checked(s, begin, &mut buf[..10], control, "MP3")?;
            if &buf[..3] != b"ID3" {
                break;
            }
            tags += 1;
            if tags > 64 {
                return Err(Error::limit("MP3 ID3 tag count exceeds 64"));
            }
            let ver = buf[3];
            if !(2..=4).contains(&ver) || buf[4] == 255 {
                return Err(Error::format("Unsupported/invalid ID3 version"));
            }
            let mask = match ver {
                2 => 63u8,
                3 => 31u8,
                _ => 15u8,
            };
            if (buf[5] & mask) != 0 {
                return Err(Error::format("Reserved ID3 flags are set"));
            }
            let mut n = 0u64;
            for &b in &buf[6..10] {
                if (b & 0x80) != 0 {
                    return Err(Error::format("Invalid ID3 synchsafe size"));
                }
                n = (n << 7) | u64::from(b);
            }
            let footer = ver == 4 && (buf[5] & 16) != 0;
            n += 10 + if footer { 10 } else { 0 };
            if n > end - begin {
                return Err(Error::format("ID3 tag exceeds MP3 source"));
            }
            if n > 67_108_864 || begin + n > 67_108_864 {
                return Err(Error::limit("MP3 leading metadata exceeds 64 MiB"));
            }
            if footer {
                let mut f = [0u8; 10];
                read_exact_checked(s, begin + n - 10, &mut f, control, "MP3")?;
                if &f[..3] != b"3DI" || f[3..10] != buf[3..10] {
                    return Err(Error::format("Invalid ID3v2.4 footer"));
                }
            }
            begin += n;
        }

        if end - begin >= 128 {
            read_exact_checked(s, end - 128, &mut buf[..3], control, "MP3")?;
            if &buf[..3] == b"TAG" {
                end -= 128;
                if end - begin >= 227 {
                    read_exact_checked(s, end - 227, &mut buf[..4], control, "MP3")?;
                    if &buf[..4] == b"TAG+" {
                        end -= 227;
                    }
                }
            }
        }

        if end - begin >= 32 {
            read_exact_checked(s, end - 32, &mut buf[..32], control, "MP3")?;
            if &buf[..8] == b"APETAGEX" {
                let n = u64::from(le32(&buf[12..16]));
                let flags = le32(&buf[20..24]);
                if le32(&buf[8..12]) != 2_000 || n < 32 || n > end - begin || n > 67_108_864 {
                    return Err(Error::format("Invalid/oversized APEv2 tag"));
                }
                end -= n;
                if (flags & 0x8000_0000) != 0 {
                    if end - begin < 32 {
                        return Err(Error::format("Missing APEv2 header"));
                    }
                    read_exact_checked(s, end - 32, &mut buf[..32], control, "MP3")?;
                    if &buf[..8] != b"APETAGEX" {
                        return Err(Error::format("Missing APEv2 header"));
                    }
                    end -= 32;
                }
            }
        }
        Ok((begin, end))
    }

    fn find_first_frame(
        s: &dyn ByteSource,
        begin: &mut u64,
        end: u64,
        control: Option<&Control<'_>>,
    ) -> Result<Mp3Header> {
        let initial = *begin;
        let mut buffer = vec![0u8; 4_096 + 1_445];
        while *begin < end && *begin - initial < 65_536 {
            let n = (end - *begin).min(buffer.len() as u64) as usize;
            let remaining = (65_536 - (*begin - initial)) as usize;
            let mut limit = n.min(4_096);
            if limit > remaining + 3 {
                limit = remaining + 3;
            }
            read_exact_checked(s, *begin, &mut buffer[..n], control, "MP3")?;
            let mut i = 0usize;
            while i + 4 <= limit {
                if let Some(h) = parse_header(&buffer[i..])
                    && (h.size as u64) <= end - (*begin + i as u64)
                {
                    let after = i + h.size;
                    if *begin + after as u64 == end
                        || (after + 4 <= n
                            && parse_header(&buffer[after..])
                                .is_some_and(|nx| nx.rate == h.rate && nx.channels == h.channels))
                    {
                        *begin += i as u64;
                        return Ok(h);
                    }
                }
                i += 1;
            }
            *begin += if limit >= 4 {
                (limit - 3) as u64
            } else {
                limit as u64
            };
        }
        Err(Error::format(
            "No valid MPEG Layer III stream within 64 KiB",
        ))
    }

    struct XingInfo {
        skip: bool,
        encoded_frames: u64,
        delay: u32,
        padding: u32,
        total_frames: u64,
    }

    fn parse_xing(frame: &[u8], h: &Mp3Header) -> Result<XingInfo> {
        let side = if h.samples == 1_152 {
            if h.channels == 1 { 17 } else { 32 }
        } else if h.channels == 1 {
            9
        } else {
            17
        };
        let mut at = 4 + side + if (frame[1] & 1) != 0 { 0 } else { 2 };
        let mut out = XingInfo {
            skip: false,
            encoded_frames: 0,
            delay: 0,
            padding: 0,
            total_frames: UNKNOWN_FRAMES,
        };
        if at + 8 > h.size || (&frame[at..at + 4] != b"Xing" && &frame[at..at + 4] != b"Info") {
            return Ok(out);
        }
        out.skip = true;
        let flags = be32(&frame[at + 4..at + 8]);
        at += 8;
        if (flags & !15) != 0 {
            return Err(Error::format("Unsupported Xing flags"));
        }
        if (flags & 1) != 0 {
            if at + 4 > h.size {
                return Err(Error::format("Truncated Xing seek/duration tag"));
            }
            out.encoded_frames = u64::from(be32(&frame[at..at + 4]));
            at += 4;
            if out.encoded_frames == 0 {
                return Err(Error::format("Zero Xing frame count"));
            }
        }
        if (flags & 2) != 0 {
            if at + 4 > h.size {
                return Err(Error::format("Truncated Xing seek/duration tag"));
            }
            at += 4;
        }
        if (flags & 4) != 0 {
            if at + 100 > h.size {
                return Err(Error::format("Truncated Xing seek/duration tag"));
            }
            at += 100;
        }
        if (flags & 8) != 0 {
            if at + 4 > h.size {
                return Err(Error::format("Truncated Xing seek/duration tag"));
            }
            at += 4;
        }
        if at + 36 <= h.size
            && (&frame[at..at + 4] == b"LAME"
                || &frame[at..at + 4] == b"Lavc"
                || &frame[at..at + 4] == b"Lavf")
        {
            let delay = u32::from(frame[at + 21]) * 16 + u32::from(frame[at + 22] >> 4);
            let padding = u32::from(frame[at + 22] & 15) * 256 + u32::from(frame[at + 23]);
            if padding < 529 {
                return Err(Error::format(
                    "Unsupported LAME padding shorter than decoder delay",
                ));
            }
            out.delay = delay + 529;
            out.padding = padding - 529;
            if out.padding != 0 && out.encoded_frames == 0 {
                return Err(Error::format(
                    "LAME trailing padding requires Xing frame count",
                ));
            }
        }
        if out.encoded_frames != 0 {
            let raw = out.encoded_frames * (h.samples as u64);
            if raw < u64::from(out.delay) + u64::from(out.padding) {
                return Err(Error::format("LAME trimming exceeds Xing sample count"));
            }
            out.total_frames = raw - u64::from(out.delay) - u64::from(out.padding);
        }
        Ok(out)
    }

    fn make_decoder(sample_rate: u32) -> Result<Box<dyn Decoder>> {
        let mut params = CodecParameters::new();
        params
            .for_codec(CODEC_TYPE_MP3)
            .with_sample_rate(sample_rate);
        symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|err| Error::format(format!("Cannot create MP3 decoder: {err}")))
    }

    /// MP3 decoder backed by pure-Rust `symphonia` (`exr_mp3`).
    pub struct Mp3Reader {
        source: Arc<dyn ByteSource>,
        info: Mp3Info,
        end: u64,
        encoded_frames: u64,
        delay: u32,
        padding: u32,
        block: usize,
        decoder: Box<dyn Decoder>,
        live_frame: u64,
        live_offset: u64,
        warmup: VecDeque<Vec<u8>>,
        points: Vec<Mp3Point>,
        stride: u64,
        cache_frame: Option<u64>,
        cache_pcm: Vec<f32>,
    }

    impl Mp3Reader {
        /// Open an MP3 file from disk (`exr_mp3_open`).
        pub fn open(path: impl AsRef<Path>, control: Option<&Control<'_>>) -> Result<Self> {
            let source = FileSource::open_with_limit(path, i64::MAX as u64)?;
            Self::open_source(Arc::new(source), control)
        }

        /// Open an MP3 stream from a seekable [`ByteSource`]
        /// (`exr_mp3_open_source`).
        pub fn open_source(
            source: Arc<dyn ByteSource>,
            control: Option<&Control<'_>>,
        ) -> Result<Self> {
            if source.size() < 4 {
                return Err(Error::argument("Invalid MP3 source"));
            }
            let (mut begin, end) = strip_tags(source.as_ref(), control)?;
            let h = find_first_frame(source.as_ref(), &mut begin, end, control)?;
            let mut frame = vec![0u8; h.size];
            read_exact_checked(source.as_ref(), begin, &mut frame, control, "MP3")?;
            let xing = parse_xing(&frame, &h)?;
            if xing.skip {
                begin += h.size as u64;
                if end - begin < 4 {
                    return Err(Error::format("MP3 Xing header has no audio frames"));
                }
                let mut next = [0u8; 4];
                read_exact_checked(source.as_ref(), begin, &mut next, control, "MP3")?;
                let Some(nh) = parse_header(&next) else {
                    return Err(Error::format("MP3 audio disagrees with Xing header"));
                };
                if nh.rate != h.rate
                    || nh.channels != h.channels
                    || nh.samples != h.samples
                    || (nh.size as u64) > end - begin
                {
                    return Err(Error::format("MP3 audio disagrees with Xing header"));
                }
            }
            let decoder = make_decoder(h.rate)?;
            poll_control(control, Stage::Read, begin, source.size())?;
            let start = Mp3Point {
                offset: begin,
                frame: 0,
                warmup: Vec::new(),
            };
            Ok(Self {
                source,
                info: Mp3Info {
                    sample_rate: h.rate,
                    channels: h.channels,
                    frames: xing.total_frames,
                },
                end,
                encoded_frames: xing.encoded_frames,
                delay: xing.delay,
                padding: xing.padding,
                block: h.samples,
                decoder,
                live_frame: 0,
                live_offset: begin,
                warmup: VecDeque::with_capacity(MP3_WARMUP_FRAMES),
                points: vec![start],
                stride: 32,
                cache_frame: None,
                cache_pcm: Vec::new(),
            })
        }

        /// Return the stream format (`exr_mp3_format`).
        pub fn format(&self) -> &Mp3Info {
            &self.info
        }

        /// Decode up to `frames` interleaved `f32` frames starting at
        /// `first_frame` (`exr_mp3_read`).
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
                .ok_or_else(|| Error::argument("MP3 read buffer size overflows"))?;
            if first_frame > self.info.frames
                || first_frame > u64::MAX - u64::from(self.delay) - 65_536
                || output.len() < required
            {
                return Err(Error::argument("Invalid or undersized MP3 read"));
            }
            if frames > MAX_AUDIO_READ_FRAMES {
                return Err(Error::limit("MP3 read exceeds 65536 sample frames"));
            }
            output[..required].fill(0.0);

            let result = self.read_inner(first_frame, frames, output, control);
            if result.is_err() {
                // A cancelled or failed read must not satisfy the next request
                // from PCM left over by the interrupted operation.
                self.cache_frame = None;
                output[..required].fill(0.0);
            }
            result
        }

        fn save_point(&mut self, offset: u64, frame: u64) {
            if offset <= self.points[self.points.len() - 1].offset
                || !frame.is_multiple_of(self.stride)
            {
                return;
            }
            if self.points.len() == MP3_POINTS {
                let mut next = Vec::with_capacity(MP3_POINTS);
                next.push(self.points[0].clone());
                for i in 1..(MP3_POINTS / 2) {
                    next.push(self.points[i * 2].clone());
                }
                self.points = next;
                self.stride *= 2;
                if !frame.is_multiple_of(self.stride) {
                    return;
                }
            }
            let warmup = self.warmup.iter().cloned().collect();
            self.points.push(Mp3Point {
                offset,
                frame,
                warmup,
            });
        }

        fn seek_decoder_to(&mut self, target_mp3_frame: u64) {
            if self.live_frame <= target_mp3_frame {
                return;
            }
            let mut chosen = &self.points[0];
            for pt in &self.points[1..] {
                if pt.frame <= target_mp3_frame {
                    chosen = pt;
                } else {
                    break;
                }
            }
            let offset = chosen.offset;
            let frame = chosen.frame;
            let warmup = chosen.warmup.clone();
            self.decoder.reset();
            self.warmup.clear();
            for prev in warmup {
                let pkt = Packet::new_from_slice(0, 0, self.block as u64, &prev);
                let _ = self.decoder.decode(&pkt);
                self.warmup.push_back(prev);
            }
            self.live_frame = frame;
            self.live_offset = offset;
            self.cache_frame = None;
        }

        fn decode_one_frame(
            &mut self,
            bytes: &[u8],
            expected_rate: u32,
            expected_channels: u32,
        ) -> Result<()> {
            let pkt = Packet::new_from_slice(0, self.live_frame, self.block as u64, bytes);
            let decoded = self
                .decoder
                .decode(&pkt)
                .map_err(|err| Error::format(format!("MP3 decoder rejected frame: {err}")))?;
            let spec = *decoded.spec();
            if spec.rate != expected_rate || spec.channels.count() as u32 != expected_channels {
                return Err(Error::format(
                    "MP3 decoder output format disagrees with frame header",
                ));
            }
            let frames = decoded.frames();
            if frames != self.block {
                return Err(Error::format("MP3 decoder produced unexpected frame size"));
            }
            let mut sbuf = SampleBuffer::<f32>::new(frames as u64, spec);
            sbuf.copy_interleaved_ref(decoded);
            let samples = sbuf.samples();
            if samples.iter().any(|s| !s.is_finite()) {
                return Err(Error::format("MP3 decoder produced nonfinite audio"));
            }
            self.cache_pcm.clear();
            self.cache_pcm.extend_from_slice(samples);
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
            let channels = self.info.channels as usize;
            let block = self.block as u64;
            let target = first_frame + u64::from(self.delay);
            let target_mp3_frame = target / block;
            let mut done = 0usize;

            // Fast path: requested samples start in the most recently decoded frame.
            if self.cache_frame == Some(target_mp3_frame) {
                let raw = target_mp3_frame * block;
                let mut end = raw + block;
                if self.info.frames != UNKNOWN_FRAMES {
                    end = end.min(self.info.frames + u64::from(self.delay));
                }
                if target < end {
                    let begin = (target - raw) as usize;
                    let count = ((end - target) as usize).min(requested);
                    let src = begin * channels;
                    let len = count * channels;
                    output[..len].copy_from_slice(&self.cache_pcm[src..src + len]);
                    done += count;
                }
            }

            let at_eof =
                self.info.frames != UNKNOWN_FRAMES && first_frame + done as u64 >= self.info.frames;
            if done < requested && !at_eof {
                let next_sample = target + done as u64;
                let next_mp3_frame = next_sample / block;
                self.seek_decoder_to(next_mp3_frame);
            }

            let work_offset = self.live_offset;
            let mut work_frames = 0u64;
            let mut bytes = vec![0u8; 1_441];

            while done < requested
                && (self.info.frames == UNKNOWN_FRAMES
                    || first_frame + (done as u64) < self.info.frames)
            {
                if self.live_offset == self.end {
                    let raw = self.live_frame * block;
                    if self.encoded_frames != 0 && self.live_frame != self.encoded_frames {
                        return Err(Error::format("MP3 EOF disagrees with Xing frame count"));
                    }
                    if raw < u64::from(self.delay) + u64::from(self.padding) {
                        return Err(Error::format("MP3 EOF precedes gapless trimming"));
                    }
                    self.info.frames = raw - u64::from(self.delay) - u64::from(self.padding);
                    break;
                }
                if work_frames >= MP3_WORK_SAMPLES
                    || self.live_offset - work_offset >= MP3_WORK_BYTES
                {
                    return Err(Error::limit(
                        "MP3 seek scan budget exhausted; retry retains verified checkpoints",
                    ));
                }
                poll_control(control, Stage::Read, done as u64, requested as u64)?;
                if self.end - self.live_offset < 4 {
                    return Err(Error::format("Trailing/truncated MP3 frame header"));
                }
                read_exact_checked(
                    self.source.as_ref(),
                    self.live_offset,
                    &mut bytes[..4],
                    control,
                    "MP3",
                )?;
                let Some(h) = parse_header(&bytes[..4]) else {
                    return Err(Error::format(
                        "Invalid/truncated or changing MP3 stream format",
                    ));
                };
                if h.rate != self.info.sample_rate
                    || h.channels != self.info.channels
                    || h.samples != self.block
                    || (h.size as u64) > self.end - self.live_offset
                {
                    return Err(Error::format(
                        "Invalid/truncated or changing MP3 stream format",
                    ));
                }
                read_exact_checked(
                    self.source.as_ref(),
                    self.live_offset + 4,
                    &mut bytes[4..h.size],
                    control,
                    "MP3",
                )?;
                let frame_offset = self.live_offset;
                let frame_index = self.live_frame;
                self.save_point(frame_offset, frame_index);
                let frame_bytes = bytes[..h.size].to_vec();
                self.decode_one_frame(&frame_bytes, self.info.sample_rate, self.info.channels)?;
                if self.warmup.len() == MP3_WARMUP_FRAMES {
                    self.warmup.pop_front();
                }
                self.warmup.push_back(frame_bytes);

                if self.live_frame > u64::MAX / block - 1 {
                    return Err(Error::limit("MP3 sample count exceeds 64 bits"));
                }
                let raw = frame_index * block;
                let mut end = raw + block;
                self.cache_frame = Some(frame_index);
                self.live_frame += 1;
                self.live_offset += h.size as u64;
                work_frames += block;

                if self.encoded_frames != 0
                    && (self.live_frame > self.encoded_frames
                        || (self.live_offset == self.end && self.live_frame != self.encoded_frames)
                        || (self.live_frame == self.encoded_frames && self.live_offset != self.end))
                {
                    return Err(Error::format("MP3 data disagrees with Xing frame count"));
                }
                if self.live_offset == self.end && self.encoded_frames == 0 {
                    if end < u64::from(self.delay) + u64::from(self.padding) {
                        return Err(Error::format("MP3 EOF precedes gapless trimming"));
                    }
                    self.info.frames = end - u64::from(self.delay) - u64::from(self.padding);
                }
                if self.info.frames != UNKNOWN_FRAMES {
                    end = end.min(self.info.frames + u64::from(self.delay));
                }
                let cur = target + done as u64;
                if cur >= raw && cur < end {
                    let begin = (cur - raw) as usize;
                    let count = ((end - cur) as usize).min(requested - done);
                    let src = begin * channels;
                    let dst = done * channels;
                    let len = count * channels;
                    output[dst..dst + len].copy_from_slice(&self.cache_pcm[src..src + len]);
                    done += count;
                }
                if self.info.frames != UNKNOWN_FRAMES
                    && first_frame + done as u64 >= self.info.frames
                {
                    break;
                }
            }
            poll_control(control, Stage::Read, done as u64, done as u64)?;
            Ok(done)
        }
    }
}

#[cfg(feature = "mp3")]
pub use enabled::Mp3Reader;

/// Disabled MP3 reader handle retained when feature `mp3` is off.
#[cfg(not(feature = "mp3"))]
pub struct Mp3Reader {
    _never: DisabledMp3,
}

#[cfg(not(feature = "mp3"))]
enum DisabledMp3 {}

#[cfg(not(feature = "mp3"))]
impl Mp3Reader {
    /// Returns `Status::Format` because feature `mp3` is disabled.
    pub fn open(_path: impl AsRef<Path>, _control: Option<&Control<'_>>) -> Result<Self> {
        Err(Error::format("MP3 codec was disabled at build time"))
    }

    /// Returns `Status::Format` because feature `mp3` is disabled.
    pub fn open_source(
        _source: Arc<dyn ByteSource>,
        _control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Err(Error::format("MP3 codec was disabled at build time"))
    }

    /// Return the stream format (`exr_mp3_format`). Unreachable when feature
    /// `mp3` is disabled because no reader handle can be constructed.
    pub fn format(&self) -> &Mp3Info {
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

// Suppress unused import warnings when feature = "mp3" is enabled.
#[cfg(feature = "mp3")]
const _: fn() = || {
    let _ = (
        std::any::type_name::<Control<'_>>,
        std::any::type_name::<Error>,
        std::any::type_name::<Result<()>>,
        std::any::type_name::<Arc<dyn ByteSource>>,
        std::any::type_name::<&Path>,
    );
};
