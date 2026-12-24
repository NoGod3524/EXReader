// SPDX-License-Identifier: MIT

//! Audio output endpoint abstraction mirroring `exr_audio_output_*` in
//! `include/exr/audio.h` and `src/audio_output.c`.
//!
//! Includes deterministic [`MemoryOutput`] and [`SilentOutput`] providers for
//! headless testing without touching any system audio device, plus an optional
//! native backend via `cpal` behind the `native-output` Cargo feature.

use std::sync::{Arc, Mutex};

use exreader_core::error::{Error, Result};

use crate::wave::MAX_AUDIO_READ_FRAMES;

/// Convert finite float samples in `[-1.0, 1.0]` to clipped signed 16-bit PCM,
/// matching `pcm16()` in `src/audio_output.c`.
pub fn f32_to_pcm16(input: &[f32], out: &mut Vec<i16>) {
    out.clear();
    out.reserve(input.len());
    for &raw in input {
        let value = f64::from(raw);
        let sample = if value <= -1.0 {
            i16::MIN
        } else if value >= 1.0 {
            i16::MAX
        } else {
            let scale = if value < 0.0 { 32_768.0 } else { 32_767.0 };
            (value * scale).round_ties_even() as i16
        };
        out.push(sample);
    }
}

/// Result returned when an output write partially accepts frames before failing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputWriteError {
    /// Frames already accepted by the sink prior to failure.
    pub written: usize,
    /// Underlying error.
    pub error: Error,
}

impl std::fmt::Display for OutputWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (written={})", self.error, self.written)
    }
}

impl std::error::Error for OutputWriteError {}

/// Sink backend trait backing [`AudioOutput`].
pub trait AudioOutputBackend: Send {
    /// Human-readable backend identifier.
    fn name(&self) -> &'static str;

    /// Queue interleaved PCM16 frames, returning accepted frame count.
    /// Backpressure may return `Ok(0)` or a partial count.
    fn write_pcm16(
        &mut self,
        samples: &[i16],
        frames: usize,
        channels: u32,
    ) -> std::result::Result<usize, OutputWriteError>;

    /// Pause or resume the sink.
    fn pause(&mut self, paused: bool) -> Result<()>;

    /// Drop any queued unplayed frames.
    fn flush(&mut self) -> Result<()>;

    /// Approximate number of queued frames.
    fn pending(&mut self) -> Result<usize>;
}

/// Validated audio output endpoint (`exr_audio_output`).
pub struct AudioOutput {
    sample_rate: u32,
    channels: u32,
    paused: bool,
    scratch: Vec<i16>,
    backend: Box<dyn AudioOutputBackend>,
}

/// Compiled default system audio backend name (`exr_audio_output_backend`).
///
/// Returns `None` when the `native-output` feature is disabled.
pub fn audio_output_backend() -> Option<&'static str> {
    #[cfg(feature = "native-output")]
    {
        #[cfg(target_os = "windows")]
        return Some("cpal/WASAPI");
        #[cfg(target_os = "macos")]
        return Some("cpal/CoreAudio");
        #[cfg(target_os = "linux")]
        return Some("cpal/ALSA");
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        return Some("cpal");
    }
    #[cfg(not(feature = "native-output"))]
    {
        None
    }
}

impl AudioOutput {
    /// Validate format constraints and open the compiled system default output
    /// device (`exr_audio_output_open`).
    ///
    /// Returns [`exreader_core::error::Status::Format`] when `native-output` is
    /// not compiled in. Never called by automated tests.
    pub fn open(sample_rate: u32, channels: u32) -> Result<Self> {
        validate_output_format(sample_rate, channels)?;
        #[cfg(feature = "native-output")]
        {
            let backend = cpal_backend::CpalBackend::open(sample_rate, channels)?;
            Ok(Self {
                sample_rate,
                channels,
                paused: false,
                scratch: Vec::new(),
                backend: Box::new(backend),
            })
        }
        #[cfg(not(feature = "native-output"))]
        {
            Err(Error::format(
                "No native audio output backend enabled (compile with feature `native-output`)",
            ))
        }
    }

    /// Wrap any deterministic or host-provided [`AudioOutputBackend`].
    pub fn from_backend(
        sample_rate: u32,
        channels: u32,
        backend: Box<dyn AudioOutputBackend>,
    ) -> Result<Self> {
        validate_output_format(sample_rate, channels)?;
        Ok(Self {
            sample_rate,
            channels,
            paused: false,
            scratch: Vec::new(),
            backend,
        })
    }

    /// Output backend name.
    pub fn backend_name(&self) -> &'static str {
        self.backend.name()
    }

    /// Sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Channel count (`1` or `2`).
    pub fn channels(&self) -> u32 {
        self.channels
    }

    /// Whether the endpoint is currently paused.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Submit interleaved finite `f32` frames clipped and converted to PCM16
    /// (`exr_audio_output_write`).
    ///
    /// Paused writes return `Ok(0)`. Partial writes before an I/O failure are
    /// reported in [`OutputWriteError::written`].
    pub fn write(
        &mut self,
        samples: &[f32],
        frames: usize,
    ) -> std::result::Result<usize, OutputWriteError> {
        if frames > MAX_AUDIO_READ_FRAMES {
            return Err(OutputWriteError {
                written: 0,
                error: Error::limit("Native audio write exceeds 65536 frames"),
            });
        }
        let needed =
            frames
                .checked_mul(self.channels as usize)
                .ok_or_else(|| OutputWriteError {
                    written: 0,
                    error: Error::argument("Audio output frame count overflows"),
                })?;
        if samples.len() < needed {
            return Err(OutputWriteError {
                written: 0,
                error: Error::argument("Missing native audio input samples"),
            });
        }
        for &v in &samples[..needed] {
            if !v.is_finite() {
                return Err(OutputWriteError {
                    written: 0,
                    error: Error::argument("Native audio samples must be finite"),
                });
            }
        }
        if self.paused || frames == 0 {
            return Ok(0);
        }
        f32_to_pcm16(&samples[..needed], &mut self.scratch);
        self.backend
            .write_pcm16(&self.scratch, frames, self.channels)
    }

    /// Pause or resume output (`exr_audio_output_pause`).
    pub fn pause(&mut self, paused: bool) -> Result<()> {
        if self.paused == paused {
            return Ok(());
        }
        self.backend.pause(paused)?;
        self.paused = paused;
        Ok(())
    }

    /// Discard queued audio frames (`exr_audio_output_flush`).
    pub fn flush(&mut self) -> Result<()> {
        self.backend.flush()
    }

    /// Query approximate queued frames (`exr_audio_output_pending`).
    pub fn pending(&mut self) -> Result<usize> {
        self.backend.pending()
    }
}

fn validate_output_format(sample_rate: u32, channels: u32) -> Result<()> {
    if !(8_000..=192_000).contains(&sample_rate) || (channels != 1 && channels != 2) {
        return Err(Error::argument(
            "Native audio requires 8000-192000 Hz and one or two channels",
        ));
    }
    Ok(())
}

/// Shared state handle for inspecting a [`MemoryOutput`] sink in tests.
#[derive(Debug, Clone, Default)]
pub struct MemoryOutputState {
    /// Queued PCM16 interleaved samples awaiting consumption.
    pub queued: Vec<i16>,
    /// Channel count observed on writes (0 before first write).
    pub channels: u32,
    /// Current paused flag.
    pub paused: bool,
    /// Total frames accepted over the lifetime of the sink.
    pub total_frames_written: u64,
    /// Optional artificial I/O failure triggered after accepting `fail_after_frames`.
    pub fail_after_frames: Option<usize>,
}

/// Deterministic in-memory audio sink for automated tests and offline capture.
pub struct MemoryOutput {
    capacity_frames: usize,
    state: Arc<Mutex<MemoryOutputState>>,
}

impl MemoryOutput {
    /// Create a memory sink accepting up to `capacity_frames` queued frames
    /// (`0` means unbounded).
    pub fn new(capacity_frames: usize) -> (Self, Arc<Mutex<MemoryOutputState>>) {
        let state = Arc::new(Mutex::new(MemoryOutputState::default()));
        (
            Self {
                capacity_frames,
                state: Arc::clone(&state),
            },
            state,
        )
    }
}

impl AudioOutputBackend for MemoryOutput {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn write_pcm16(
        &mut self,
        samples: &[i16],
        frames: usize,
        channels: u32,
    ) -> std::result::Result<usize, OutputWriteError> {
        let mut st = self.state.lock().map_err(|_| OutputWriteError {
            written: 0,
            error: Error::io("Memory audio sink lock poisoned"),
        })?;
        let ch = channels as usize;
        st.channels = channels;
        let queued_frames = st.queued.len() / ch;
        let avail = if self.capacity_frames == 0 {
            frames
        } else {
            self.capacity_frames
                .saturating_sub(queued_frames)
                .min(frames)
        };
        let fail_limit = st.fail_after_frames.take();
        let take = fail_limit.map_or(avail, |limit| avail.min(limit));
        st.queued.extend_from_slice(&samples[..take * ch]);
        st.total_frames_written += take as u64;
        if let Some(limit) = fail_limit
            && take <= limit
            && take < frames
        {
            return Err(OutputWriteError {
                written: take,
                error: Error::io("Injected memory output write failure"),
            });
        }
        Ok(take)
    }

    fn pause(&mut self, paused: bool) -> Result<()> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| Error::io("Memory audio sink lock poisoned"))?;
        st.paused = paused;
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| Error::io("Memory audio sink lock poisoned"))?;
        st.queued.clear();
        Ok(())
    }

    fn pending(&mut self) -> Result<usize> {
        let st = self
            .state
            .lock()
            .map_err(|_| Error::io("Memory audio sink lock poisoned"))?;
        if st.channels == 0 {
            Ok(0)
        } else {
            Ok(st.queued.len() / st.channels as usize)
        }
    }
}

/// Deterministic silent sink that tracks frame counts without allocating audio.
#[derive(Debug)]
pub struct SilentOutput {
    capacity_frames: usize,
    queued_frames: usize,
    paused: bool,
}

impl SilentOutput {
    /// Create a silent sink with bounded queue capacity (`capacity_frames > 0`).
    pub fn new(capacity_frames: usize) -> Self {
        Self {
            capacity_frames: capacity_frames.max(1),
            queued_frames: 0,
            paused: false,
        }
    }

    /// Whether the silent sink is paused.
    pub fn is_paused(&self) -> bool {
        self.paused
    }
}

impl AudioOutputBackend for SilentOutput {
    fn name(&self) -> &'static str {
        "silent"
    }

    fn write_pcm16(
        &mut self,
        _samples: &[i16],
        frames: usize,
        _channels: u32,
    ) -> std::result::Result<usize, OutputWriteError> {
        let avail = self
            .capacity_frames
            .saturating_sub(self.queued_frames)
            .min(frames);
        self.queued_frames += avail;
        Ok(avail)
    }

    fn pause(&mut self, paused: bool) -> Result<()> {
        self.paused = paused;
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.queued_frames = 0;
        Ok(())
    }

    fn pending(&mut self) -> Result<usize> {
        Ok(self.queued_frames)
    }
}

#[cfg(feature = "native-output")]
mod cpal_backend {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{BufferSize, Stream, StreamConfig};
    use exreader_core::error::{Error, Result};

    use super::{AudioOutputBackend, OutputWriteError};

    const RING_CAPACITY_FRAMES: usize = 4096 * 4;

    pub(super) struct CpalBackend {
        stream: Stream,
        queue: Arc<Mutex<VecDeque<i16>>>,
        channels: u32,
        paused: bool,
        last_error: Arc<Mutex<Option<String>>>,
    }

    impl CpalBackend {
        pub(super) fn open(sample_rate: u32, channels: u32) -> Result<Self> {
            let host = cpal::default_host();
            let device = host
                .default_output_device()
                .ok_or_else(|| Error::io("No default system audio output device available"))?;
            let config = StreamConfig {
                channels: channels as u16,
                sample_rate,
                buffer_size: BufferSize::Default,
            };
            let queue: Arc<Mutex<VecDeque<i16>>> = Arc::new(Mutex::new(VecDeque::with_capacity(
                RING_CAPACITY_FRAMES * channels as usize,
            )));
            let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
            let q_cb = Arc::clone(&queue);
            let e_cb = Arc::clone(&last_error);
            let stream = device
                .build_output_stream(
                    config,
                    move |data: &mut [f32], _| {
                        if let Ok(mut q) = q_cb.lock() {
                            for sample in data.iter_mut() {
                                *sample = if let Some(s) = q.pop_front() {
                                    f32::from(s) / if s < 0 { 32_768.0 } else { 32_767.0 }
                                } else {
                                    0.0
                                };
                            }
                        } else {
                            data.fill(0.0);
                        }
                    },
                    move |err| {
                        if let Ok(mut slot) = e_cb.lock() {
                            *slot = Some(err.to_string());
                        }
                    },
                    None,
                )
                .map_err(|err| Error::io(format!("Native audio open failed: {err}")))?;
            stream
                .play()
                .map_err(|err| Error::io(format!("Native audio start failed: {err}")))?;
            Ok(Self {
                stream,
                queue,
                channels,
                paused: false,
                last_error,
            })
        }
    }

    impl AudioOutputBackend for CpalBackend {
        fn name(&self) -> &'static str {
            super::audio_output_backend().unwrap_or("cpal")
        }

        fn write_pcm16(
            &mut self,
            samples: &[i16],
            frames: usize,
            channels: u32,
        ) -> std::result::Result<usize, OutputWriteError> {
            if let Ok(mut slot) = self.last_error.lock()
                && let Some(msg) = slot.take()
            {
                return Err(OutputWriteError {
                    written: 0,
                    error: Error::io(format!("Native audio write failed: {msg}")),
                });
            }
            let mut q = self.queue.lock().map_err(|_| OutputWriteError {
                written: 0,
                error: Error::io("Native audio queue lock poisoned"),
            })?;
            let ch = channels as usize;
            let queued_frames = q.len() / ch;
            let accept = RING_CAPACITY_FRAMES
                .saturating_sub(queued_frames)
                .min(frames);
            q.extend(&samples[..accept * ch]);
            Ok(accept)
        }

        fn pause(&mut self, paused: bool) -> Result<()> {
            if self.paused == paused {
                return Ok(());
            }
            if paused {
                self.stream
                    .pause()
                    .map_err(|err| Error::io(format!("Native audio pause failed: {err}")))?;
            } else {
                self.stream
                    .play()
                    .map_err(|err| Error::io(format!("Native audio resume failed: {err}")))?;
            }
            self.paused = paused;
            Ok(())
        }

        fn flush(&mut self) -> Result<()> {
            let mut q = self
                .queue
                .lock()
                .map_err(|_| Error::io("Native audio queue lock poisoned"))?;
            q.clear();
            Ok(())
        }

        fn pending(&mut self) -> Result<usize> {
            let q = self
                .queue
                .lock()
                .map_err(|_| Error::io("Native audio queue lock poisoned"))?;
            Ok(q.len() / self.channels as usize)
        }
    }
}
