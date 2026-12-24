// SPDX-License-Identifier: MIT

//! Format-independent PCM streaming reader mirroring `exr_pcm_*` in
//! `include/exr/audio.h` and `src/pcm.c`.

use std::path::Path;
use std::sync::Arc;

use exreader_core::error::{Control, Error, Result, Stage, Status, poll_control};
use exreader_core::source::{ByteSource, FileSource};

use crate::aac::AacReader;
use crate::flac::{FlacReader, UNKNOWN_FRAMES};
use crate::m4b::M4bReader;
use crate::mp3::Mp3Reader;
use crate::wave::{MAX_AUDIO_READ_FRAMES, WaveReader, read_exact_checked};

/// Format descriptor for a PCM stream (`exr_pcm_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmInfo {
    /// Sampling rate in Hz (`1..=1_048_575`).
    pub sample_rate: u32,
    /// Interleaved channel count (`1..=32`).
    pub channels: u32,
    /// Channel mask (`0` leaves channel ordering unspecified).
    pub channel_mask: u32,
    /// Total frames, or [`UNKNOWN_FRAMES`] when unknown.
    pub frames: u64,
}

/// Host-supplied PCM source callback trait (`exr_pcm_read_fn` + release).
pub trait PcmProvider: Send {
    /// Read up to `frames` interleaved finite `f32` frames at `first_frame`.
    fn read(
        &mut self,
        first_frame: u64,
        frames: usize,
        output: &mut [f32],
        control: Option<&Control<'_>>,
    ) -> Result<usize>;
}

enum PcmInner {
    Custom(Box<dyn PcmProvider>),
    Wave(WaveReader),
    Flac(FlacReader),
    Mp3(Mp3Reader),
    Aac(Box<AacReader>),
    M4b(Box<M4bReader>),
}

/// Format-independent PCM reader (`exr_pcm`).
pub struct PcmReader {
    info: PcmInfo,
    inner: PcmInner,
}

fn validate_pcm_info(info: &PcmInfo) -> bool {
    info.sample_rate != 0
        && info.sample_rate <= 1_048_575
        && info.channels != 0
        && info.channels <= 32
        && (info.channel_mask == 0 || info.channel_mask.count_ones() == info.channels)
}

impl PcmReader {
    /// Construct a PCM reader from a custom provider (`exr_pcm_create`).
    pub fn create(info: PcmInfo, provider: Box<dyn PcmProvider>) -> Result<Self> {
        if !validate_pcm_info(&info) {
            return Err(Error::argument("Invalid PCM provider input"));
        }
        Ok(Self {
            info,
            inner: PcmInner::Custom(provider),
        })
    }

    /// Auto-detect and open an audio file on disk (`exr_pcm_open`).
    pub fn open(path: impl AsRef<Path>, control: Option<&Control<'_>>) -> Result<Self> {
        let source = FileSource::open_with_limit(path, i64::MAX as u64)?;
        Self::open_source(Arc::new(source), control)
    }

    /// Auto-detect WAV, FLAC, MP3, ADTS AAC, or M4A/M4B from a seekable
    /// [`ByteSource`] (`exr_pcm_open_source`).
    pub fn open_source(source: Arc<dyn ByteSource>, control: Option<&Control<'_>>) -> Result<Self> {
        if source.size() < 4 {
            return Err(Error::argument("Invalid PCM byte source"));
        }
        let mut sig = [0u8; 8];
        let sig_len = (source.size() as usize).min(sig.len());
        read_exact_checked(source.as_ref(), 0, &mut sig[..sig_len], control, "PCM")?;

        let bmff = sig_len == 8
            && matches!(
                &sig[4..8],
                b"ftyp" | b"free" | b"skip" | b"wide" | b"mdat" | b"moov"
            );
        let is_riff = &sig[..4] == b"RIFF";
        let is_flac = &sig[..4] == b"fLaC";
        let is_id3 = &sig[..3] == b"ID3";
        let is_mpeg_sync = sig[0] == 0xff && (sig[1] & 0xe0) == 0xe0;

        if !bmff && !is_riff && !is_flac && !is_id3 && !is_mpeg_sync {
            return Err(Error::format("Unknown PCM source codec"));
        }

        if is_riff {
            let wave = WaveReader::open_source(source, control)?;
            let wi = *wave.format();
            return Ok(Self {
                info: PcmInfo {
                    sample_rate: wi.sample_rate,
                    channels: wi.channels,
                    channel_mask: wi.channel_mask,
                    frames: wi.frames,
                },
                inner: PcmInner::Wave(wave),
            });
        }
        if is_flac {
            let flac = FlacReader::open_source(source, control)?;
            let fi = *flac.format();
            return Ok(Self {
                info: PcmInfo {
                    sample_rate: fi.sample_rate,
                    channels: fi.channels,
                    channel_mask: 0,
                    frames: fi.frames,
                },
                inner: PcmInner::Flac(flac),
            });
        }
        if bmff {
            let m4b = M4bReader::open_source(source, control)?;
            let mi = *m4b.format();
            return Ok(Self {
                info: PcmInfo {
                    sample_rate: mi.sample_rate,
                    channels: mi.channels,
                    channel_mask: 0,
                    frames: mi.frames,
                },
                inner: PcmInner::M4b(Box::new(m4b)),
            });
        }

        let adts_sync = sig[0] == 0xff && (sig[1] & 6) == 0;
        let mp3_result = if adts_sync {
            Err(Error::format("ADTS sync header"))
        } else {
            Mp3Reader::open_source(Arc::clone(&source), control)
        };
        match mp3_result {
            Ok(mp3) => {
                let mi = *mp3.format();
                Ok(Self {
                    info: PcmInfo {
                        sample_rate: mi.sample_rate,
                        channels: mi.channels,
                        channel_mask: 0,
                        frames: mi.frames,
                    },
                    inner: PcmInner::Mp3(mp3),
                })
            }
            Err(err) if err.status == Status::Format => {
                let aac = AacReader::open_source(source, control)?;
                let ai = *aac.format();
                Ok(Self {
                    info: PcmInfo {
                        sample_rate: ai.sample_rate,
                        channels: ai.channels,
                        channel_mask: 0,
                        frames: ai.frames,
                    },
                    inner: PcmInner::Aac(Box::new(aac)),
                })
            }
            Err(err) => Err(err),
        }
    }

    /// Return the stream format (`exr_pcm_format`).
    pub fn format(&self) -> &PcmInfo {
        &self.info
    }

    /// Read up to `frames` interleaved `f32` frames at `first_frame`
    /// (`exr_pcm_read`).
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
            .ok_or_else(|| Error::argument("PCM read buffer size overflows"))?;
        if first_frame > self.info.frames || first_frame == u64::MAX || output.len() < required {
            return Err(Error::argument("Invalid or undersized PCM read"));
        }
        if frames > MAX_AUDIO_READ_FRAMES {
            return Err(Error::limit("PCM read exceeds 65536 frames"));
        }
        output[..required].fill(0.0);

        let remaining = if self.info.frames == UNKNOWN_FRAMES {
            u64::MAX - first_frame
        } else {
            self.info.frames - first_frame
        };
        let limit = frames.min(remaining.min(usize::MAX as u64) as usize);

        let result = (|| -> Result<usize> {
            poll_control(control, Stage::Read, 0, limit as u64)?;
            let got = if limit == 0 {
                0
            } else {
                match &mut self.inner {
                    PcmInner::Custom(p) => p.read(first_frame, limit, output, control)?,
                    PcmInner::Wave(w) => w.read(first_frame, limit, output, control)?,
                    PcmInner::Flac(f) => f.read(first_frame, limit, output, control)?,
                    PcmInner::Mp3(m) => m.read(first_frame, limit, output, control)?,
                    PcmInner::Aac(a) => a.read(first_frame, limit, output, control)?,
                    PcmInner::M4b(m) => m.read(first_frame, limit, output, control)?,
                }
            };
            if got > limit {
                return Err(Error::format("PCM provider returned too many frames"));
            }
            if output[..got * channels].iter().any(|s| !s.is_finite()) {
                return Err(Error::format("PCM provider returned nonfinite audio"));
            }
            if self.info.frames != UNKNOWN_FRAMES && got < limit {
                return Err(Error::format(
                    "PCM provider ended before its declared frame count",
                ));
            }
            poll_control(control, Stage::Read, got as u64, got as u64)?;
            Ok(got)
        })();

        match result {
            Ok(got) => {
                match &self.inner {
                    PcmInner::Flac(f) => self.info.frames = f.format().frames,
                    #[cfg(feature = "mp3")]
                    PcmInner::Mp3(m) => self.info.frames = m.format().frames,
                    #[cfg(feature = "aac")]
                    PcmInner::Aac(a) => self.info.frames = a.format().frames,
                    _ => {}
                }
                Ok(got)
            }
            Err(err) => {
                output[..required].fill(0.0);
                Err(err)
            }
        }
    }
}
