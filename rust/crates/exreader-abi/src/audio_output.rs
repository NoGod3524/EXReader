// SPDX-License-Identifier: MIT
//! Default playback device. Enumerating compiled support does not open it.
use crate::{raw::*, support::*};
use exreader_audio::{AudioOutput, MAX_AUDIO_READ_FRAMES};
use exreader_core::error::Error;
use std::ffi::{c_char, c_int};

impl Handle for exr_audio_output {
    type Data = AudioOutput;
}

#[cfg(not(windows))]
mod device {
    use super::AudioOutput;
    use std::{
        ffi::{CString, c_char},
        sync::LazyLock,
    };
    pub(super) fn name() -> *const c_char {
        static NAME: LazyLock<Option<CString>> = LazyLock::new(|| {
            exreader_audio::audio_output_backend()
                .and_then(|v| CString::new(v.strip_prefix("cpal/").unwrap_or(v)).ok())
        });
        NAME.as_ref().map_or(std::ptr::null(), |v| v.as_ptr())
    }
    pub(super) fn open(rate: u32, channels: u32) -> exreader_core::error::Result<AudioOutput> {
        AudioOutput::open(rate, channels)
    }
}

#[cfg(windows)]
mod device {
    use super::{AudioOutput, Error, c_char};
    use exreader_audio::{AudioOutputBackend, OutputWriteError};
    use exreader_core::error::Result;
    use std::{collections::VecDeque, ptr::null_mut};
    use windows_sys::Win32::Media::Audio::*;

    const HEADER: u32 = size_of::<WAVEHDR>() as u32;
    const QUEUE: usize = 8;
    const BLOCK: usize = 2048;

    // Neither header nor sample allocation moves while WinMM owns the packet.
    // WinMM writes status flags asynchronously, so the header stays behind a raw
    // pointer until unprepare confirms ownership has returned to this thread.
    struct Packet {
        header: *mut WAVEHDR,
        _pcm: Vec<i16>,
        frames: usize,
    }
    impl Drop for Packet {
        fn drop(&mut self) {
            // SAFETY: only dropped before preparation or after successful unprepare.
            unsafe {
                drop(Box::from_raw(self.header));
            }
        }
    }
    struct WaveOut {
        handle: HWAVEOUT,
        queue: VecDeque<Packet>,
        paused: bool,
    }
    // SAFETY: the device handle permits transfer. Host operations are serialized,
    // and only WinMM accesses queued buffers until they have been released.
    unsafe impl Send for WaveOut {}
    fn checked(code: u32) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(Error::io(format!("waveOut returned {code}")))
        }
    }
    pub(super) fn name() -> *const c_char {
        c"waveOut".as_ptr()
    }
    pub(super) fn open(rate: u32, channels: u32) -> Result<AudioOutput> {
        if !(8000..=192000).contains(&rate) || !(1..=2).contains(&channels) {
            return Err(Error::argument("Invalid audio output format"));
        }
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels as u16,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * channels * 2,
            nBlockAlign: (channels * 2) as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut handle = null_mut();
        // SAFETY: initialized PCM format, no callbacks, valid output handle slot.
        checked(unsafe {
            waveOutOpen(
                &raw mut handle,
                WAVE_MAPPER,
                &raw const format,
                0,
                0,
                CALLBACK_NULL,
            )
        })?;
        AudioOutput::from_backend(
            rate,
            channels,
            Box::new(WaveOut {
                handle,
                queue: VecDeque::with_capacity(QUEUE),
                paused: false,
            }),
        )
    }
    impl WaveOut {
        fn reap(&mut self) -> Result<()> {
            while let Some(p) = self.queue.front() {
                // SAFETY: packet retains both allocations until the API confirms release.
                let result = unsafe { waveOutUnprepareHeader(self.handle, p.header, HEADER) };
                if result == WAVERR_STILLPLAYING {
                    break;
                }
                checked(result)?;
                self.queue.pop_front();
            }
            Ok(())
        }
        fn submit(&mut self, data: &[i16], frames: usize) -> Result<()> {
            let mut pcm = data.to_owned();
            let header = Box::into_raw(Box::new(WAVEHDR {
                lpData: pcm.as_mut_ptr().cast(),
                dwBufferLength: std::mem::size_of_val(data) as u32,
                ..WAVEHDR::default()
            }));
            let p = Packet {
                header,
                _pcm: pcm,
                frames,
            };
            // SAFETY: both allocations are fixed and live through unprepare. The
            // preallocated queue has a free slot, so enqueueing cannot allocate.
            unsafe {
                checked(waveOutPrepareHeader(self.handle, header, HEADER))?;
                let code = waveOutWrite(self.handle, header, HEADER);
                if code != 0 {
                    if waveOutUnprepareHeader(self.handle, header, HEADER) != 0 {
                        self.queue.push_back(p);
                    }
                    return checked(code);
                }
            }
            self.queue.push_back(p);
            Ok(())
        }
    }
    impl AudioOutputBackend for WaveOut {
        fn name(&self) -> &'static str {
            "waveOut"
        }
        fn write_pcm16(
            &mut self,
            samples: &[i16],
            frames: usize,
            channels: u32,
        ) -> std::result::Result<usize, OutputWriteError> {
            let mut written = 0;
            self.reap()
                .map_err(|error| OutputWriteError { written, error })?;
            let ch = channels as usize;
            while written < frames && self.queue.len() < QUEUE {
                let n = BLOCK.min(frames - written);
                self.submit(&samples[written * ch..(written + n) * ch], n)
                    .map_err(|error| OutputWriteError { written, error })?;
                written += n;
            }
            Ok(written)
        }
        fn pause(&mut self, paused: bool) -> Result<()> {
            // SAFETY: the handle remains open throughout this serialized operation.
            checked(unsafe {
                if paused {
                    waveOutPause(self.handle)
                } else {
                    waveOutRestart(self.handle)
                }
            })?;
            self.paused = paused;
            Ok(())
        }
        fn flush(&mut self) -> Result<()> {
            // SAFETY: reset returns queued packets to the device owner.
            checked(unsafe { waveOutReset(self.handle) })?;
            self.reap()?;
            if !self.queue.is_empty() {
                return Err(Error::io("waveOut still owns reset buffers"));
            }
            if self.paused {
                self.pause(true)?;
            }
            Ok(())
        }
        fn pending(&mut self) -> Result<usize> {
            self.reap()?;
            Ok(self.queue.iter().map(|p| p.frames).sum())
        }
    }
    impl Drop for WaveOut {
        fn drop(&mut self) {
            // SAFETY: one owner closes the handle once, after attempting to return all
            // packets. A failed driver must never retain a pointer into freed memory.
            unsafe {
                waveOutReset(self.handle);
                let _ = self.reap();
                for p in self.queue.drain(..) {
                    std::mem::forget(p);
                }
                waveOutClose(self.handle);
            }
        }
    }
}
const _: crate::contracts::exr_audio_output_backend = exr_audio_output_backend;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_output_backend() -> *const c_char {
    value(std::ptr::null(), || Ok(device::name()))
}

const _: crate::contracts::exr_audio_output_open = exr_audio_output_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_output_open(
    sample_rate: u32,
    channels: u32,
    out: *mut *mut exr_audio_output,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            *slot = give(device::open(sample_rate, channels)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_output_free = exr_audio_output_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_output_free(output: *mut exr_audio_output) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            drop(take(output));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_output_write = exr_audio_output_write;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_output_write(
    output: *mut exr_audio_output,
    samples: *const f32,
    frames: usize,
    written: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let n = crate::support::output(written)?;
            let sink = get_mut(output)?;
            if frames > MAX_AUDIO_READ_FRAMES {
                return Err(Error::limit("Audio output request exceeds 65536 frames"));
            }
            let len = frames * sink.channels() as usize;
            let samples = slice(samples, len, len)?;
            match sink.write(samples, frames) {
                Ok(count) => {
                    *n = count;
                    Ok(())
                }
                Err(failure) => {
                    *n = failure.written;
                    Err(failure.error)
                }
            }
        })
    }
}

const _: crate::contracts::exr_audio_output_pause = exr_audio_output_pause;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_output_pause(
    output: *mut exr_audio_output,
    paused: c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || get_mut(output)?.pause(paused != 0)) }
}

const _: crate::contracts::exr_audio_output_flush = exr_audio_output_flush;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_output_flush(
    output: *mut exr_audio_output,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || get_mut(output)?.flush()) }
}

const _: crate::contracts::exr_audio_output_pending = exr_audio_output_pending;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_output_pending(
    output: *mut exr_audio_output,
    frames: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = crate::support::output(frames)?;
            *slot = get_mut(output)?.pending()?;
            Ok(())
        })
    }
}
