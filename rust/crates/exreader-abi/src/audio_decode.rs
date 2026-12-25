// SPDX-License-Identifier: MIT
//! Synchronous random-access readers. The descriptor, provider control and
//! borrowed format view have distinct lifetimes. The view's address is stable
//! even when a decoder discovers the duration at EOF.
use crate::{formats::source_input, raw::*, support::*};
use exreader_audio::*;
use exreader_core::error::{Control, Error, Result};
use std::{
    cell::{Cell, RefCell},
    ffi::{c_char, c_int, c_void},
    ptr::null,
    sync::{
        Arc,
        atomic::{AtomicPtr, Ordering},
    },
};

struct Lease(exr_context_release_fn, *mut c_void);
impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            // SAFETY: only successful opens install a lease, dropped after the reader.
            unsafe { release(self.1) };
        }
    }
}
type HostControl = Arc<AtomicPtr<exr_control>>;
struct Provider {
    input: exr_pcm_input,
    control: HostControl,
}
// SAFETY: host calls are serialized and execute synchronously on the calling thread.
unsafe impl Send for Provider {}
impl PcmProvider for Provider {
    fn read(
        &mut self,
        first_frame: u64,
        frames: usize,
        output: &mut [f32],
        _: Option<&Control<'_>>,
    ) -> Result<usize> {
        let read = self
            .input
            .read
            .ok_or_else(|| Error::argument("Missing PCM reader"))?;
        let mut n = 0;
        let mut err = exr_error::default();
        // SAFETY: output is initialized and exclusive. Control belongs to the current
        // serialized decode call. No borrowed pointer survives the callback.
        let code = unsafe {
            read(
                self.input.context,
                first_frame,
                frames,
                output.as_mut_ptr(),
                &raw mut n,
                self.control.load(Ordering::Relaxed),
                &raw mut err,
            )
        };
        callback(code, &err)?;
        Ok(n)
    }
}
fn sample_count(frames: usize, channels: u32) -> Result<usize> {
    if frames > MAX_AUDIO_READ_FRAMES {
        return Err(Error::limit("Audio request exceeds 65536 frames"));
    }
    frames
        .checked_mul(channels as usize)
        .ok_or_else(|| Error::argument("Invalid PCM length"))
}
unsafe fn samples<'a>(ptr: *mut f32, n: usize) -> Result<&'a mut [f32]> {
    if n == 0 {
        return Ok(&mut []);
    }
    if ptr.is_null() || !ptr.is_aligned() {
        return Err(Error::argument("Missing PCM output"));
    }
    // SAFETY: bounded frames and channel count. Initialize all caller slots before
    // forming Rust references so uninitialized host memory is never read.
    unsafe {
        ptr.write_bytes(0, n);
        Ok(std::slice::from_raw_parts_mut(ptr, n))
    }
}
pub(crate) trait ReadAudio {
    type Info: Copy;
    fn view(&self) -> Self::Info;
    fn channels(&self) -> u32;
    fn decode_into(
        &mut self,
        first: u64,
        frames: usize,
        out: &mut [f32],
        control: Option<&Control<'_>>,
    ) -> Result<usize>;
}
pub(crate) struct Decoder<R: ReadAudio> {
    reader: RefCell<R>,
    info: Cell<R::Info>,
    control: Option<HostControl>,
    _lease: Option<Lease>,
}
impl<R: ReadAudio> Decoder<R> {
    fn new(reader: R, lease: Option<Lease>, control: Option<HostControl>) -> Self {
        Self {
            info: Cell::new(reader.view()),
            reader: RefCell::new(reader),
            control,
            _lease: lease,
        }
    }
    unsafe fn decode(
        &self,
        first: u64,
        frames: usize,
        out: *mut f32,
        control: *const exr_control,
    ) -> Result<usize> {
        let mut reader = self
            .reader
            .try_borrow_mut()
            .map_err(|_| Error::argument("Reentrant audio read"))?;
        let n = sample_count(frames, reader.channels())?;
        // SAFETY: the host supplies an exclusive interleaved output range and the
        // control descriptor for this synchronous call.
        let out = unsafe { samples(out, n)? };
        if let Some(c) = &self.control {
            c.store(control.cast_mut(), Ordering::Relaxed);
        }
        // SAFETY: no callback outlives this read.
        let result =
            unsafe { with_control(control, |c| reader.decode_into(first, frames, out, c)) };
        if let Some(c) = &self.control {
            c.store(std::ptr::null_mut(), Ordering::Relaxed);
        }
        self.info.set(reader.view());
        if result.is_err() {
            out.fill(0.0);
        }
        result
    }
}
macro_rules! decoder {
 ($handle:ident,$reader:ident,$info:ident,$x:ident,$($key:ident:$field:expr),* )=>{
 impl Handle for $handle {type Data=Decoder<$reader>;}
 impl ReadAudio for $reader{
 type Info=$info;
 fn view(&self)->Self::Info{
 let $x=self.format();
 $info{sample_rate:$x.sample_rate,channels:$x.channels,frames:$x.frames,$($key:$field,)*}
 }
 fn channels(&self)->u32{self.format().channels}
 fn decode_into(&mut self,first:u64,frames:usize,out:&mut[f32],control:Option<&Control<'_>>)->Result<usize>{self.read(first,frames,out,control)}
 }
 };
}
decoder!(exr_wave,WaveReader,exr_wave_info,x,bits_per_sample:x.bits_per_sample,valid_bits:x.valid_bits,channel_mask:x.channel_mask,floating:x.floating.into());
decoder!(exr_flac,FlacReader,exr_flac_info,x,bits_per_sample:x.bits_per_sample);
decoder!(exr_mp3, Mp3Reader, exr_mp3_info, x,);
decoder!(exr_aac, AacReader, exr_aac_info, x,);
decoder!(exr_m4b, M4bReader, exr_m4b_info, x,);
decoder!(exr_pcm,PcmReader,exr_pcm_info,x,channel_mask:x.channel_mask);

const _: crate::contracts::exr_wave_open = exr_wave_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_wave_open(
    path: *const c_char,
    control: *const exr_control,
    out: *mut *mut exr_wave,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let reader = with_control(control, |c| WaveReader::open(string(path)?, c))?;
            *slot = give(Decoder::new(reader, None, None));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_wave_open_source = exr_wave_open_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_wave_open_source(
    source: *const exr_source,
    out: *mut *mut exr_wave,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let desc = *input(source)?;
            let bytes = Arc::new(source_input(source)?);
            let reader = with_control(&raw const desc.control, |c| {
                WaveReader::open_source(bytes, c)
            })?;
            *slot = give(Decoder::new(
                reader,
                Some(Lease(desc.release, desc.context)),
                None,
            ));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_wave_free = exr_wave_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_wave_free(wave: *mut exr_wave) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(wave)?.reader.try_borrow_mut().is_ok() {
                drop(take(wave));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_wave_format = exr_wave_format;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_wave_format(wave: *const exr_wave) -> *const exr_wave_info {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(null(), || Ok(get(wave)?.info.as_ptr().cast_const())) }
}

const _: crate::contracts::exr_wave_read = exr_wave_read;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_wave_read(
    wave: *mut exr_wave,
    first_frame: u64,
    frames: usize,
    output: *mut f32,
    read: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = crate::support::output(read)?;
            *slot = get(wave)?.decode(first_frame, frames, output, control)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_flac_open = exr_flac_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_flac_open(
    path: *const c_char,
    control: *const exr_control,
    out: *mut *mut exr_flac,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let reader = with_control(control, |c| FlacReader::open(string(path)?, c))?;
            *slot = give(Decoder::new(reader, None, None));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_flac_open_source = exr_flac_open_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_flac_open_source(
    source: *const exr_source,
    out: *mut *mut exr_flac,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let desc = *input(source)?;
            let bytes = Arc::new(source_input(source)?);
            let reader = with_control(&raw const desc.control, |c| {
                FlacReader::open_source(bytes, c)
            })?;
            *slot = give(Decoder::new(
                reader,
                Some(Lease(desc.release, desc.context)),
                None,
            ));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_flac_free = exr_flac_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_flac_free(flac: *mut exr_flac) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(flac)?.reader.try_borrow_mut().is_ok() {
                drop(take(flac));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_flac_format = exr_flac_format;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_flac_format(flac: *const exr_flac) -> *const exr_flac_info {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(null(), || Ok(get(flac)?.info.as_ptr().cast_const())) }
}

const _: crate::contracts::exr_flac_read = exr_flac_read;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_flac_read(
    flac: *mut exr_flac,
    first_frame: u64,
    frames: usize,
    output: *mut f32,
    read: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = crate::support::output(read)?;
            *slot = get(flac)?.decode(first_frame, frames, output, control)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_aac_available = exr_aac_available;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_aac_available() -> c_int {
    aac_available().into()
}

const _: crate::contracts::exr_aac_open = exr_aac_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_aac_open(
    path: *const c_char,
    control: *const exr_control,
    out: *mut *mut exr_aac,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let reader = with_control(control, |c| AacReader::open(string(path)?, c))?;
            *slot = give(Decoder::new(reader, None, None));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_aac_open_source = exr_aac_open_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_aac_open_source(
    source: *const exr_source,
    out: *mut *mut exr_aac,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let desc = *input(source)?;
            let bytes = Arc::new(source_input(source)?);
            let reader = with_control(&raw const desc.control, |c| {
                AacReader::open_source(bytes, c)
            })?;
            *slot = give(Decoder::new(
                reader,
                Some(Lease(desc.release, desc.context)),
                None,
            ));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_aac_free = exr_aac_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_aac_free(aac: *mut exr_aac) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(aac)?.reader.try_borrow_mut().is_ok() {
                drop(take(aac));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_aac_format = exr_aac_format;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_aac_format(aac: *const exr_aac) -> *const exr_aac_info {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(null(), || Ok(get(aac)?.info.as_ptr().cast_const())) }
}

const _: crate::contracts::exr_aac_read = exr_aac_read;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_aac_read(
    aac: *mut exr_aac,
    first_frame: u64,
    frames: usize,
    output: *mut f32,
    read: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = crate::support::output(read)?;
            *slot = get(aac)?.decode(first_frame, frames, output, control)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_mp3_available = exr_mp3_available;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_mp3_available() -> c_int {
    mp3_available().into()
}

const _: crate::contracts::exr_mp3_open = exr_mp3_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_mp3_open(
    path: *const c_char,
    control: *const exr_control,
    out: *mut *mut exr_mp3,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let reader = with_control(control, |c| Mp3Reader::open(string(path)?, c))?;
            *slot = give(Decoder::new(reader, None, None));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_mp3_open_source = exr_mp3_open_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_mp3_open_source(
    source: *const exr_source,
    out: *mut *mut exr_mp3,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let desc = *input(source)?;
            let bytes = Arc::new(source_input(source)?);
            let reader = with_control(&raw const desc.control, |c| {
                Mp3Reader::open_source(bytes, c)
            })?;
            *slot = give(Decoder::new(
                reader,
                Some(Lease(desc.release, desc.context)),
                None,
            ));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_mp3_free = exr_mp3_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_mp3_free(mp3: *mut exr_mp3) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(mp3)?.reader.try_borrow_mut().is_ok() {
                drop(take(mp3));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_mp3_format = exr_mp3_format;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_mp3_format(mp3: *const exr_mp3) -> *const exr_mp3_info {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(null(), || Ok(get(mp3)?.info.as_ptr().cast_const())) }
}

const _: crate::contracts::exr_mp3_read = exr_mp3_read;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_mp3_read(
    mp3: *mut exr_mp3,
    first_frame: u64,
    frames: usize,
    output: *mut f32,
    read: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = crate::support::output(read)?;
            *slot = get(mp3)?.decode(first_frame, frames, output, control)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_m4b_available = exr_m4b_available;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_available() -> c_int {
    m4b_available().into()
}

const _: crate::contracts::exr_m4b_open = exr_m4b_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_open(
    path: *const c_char,
    control: *const exr_control,
    out: *mut *mut exr_m4b,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let reader = with_control(control, |c| M4bReader::open(string(path)?, c))?;
            *slot = give(Decoder::new(reader, None, None));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_m4b_open_source = exr_m4b_open_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_open_source(
    source: *const exr_source,
    out: *mut *mut exr_m4b,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let desc = *input(source)?;
            let bytes = Arc::new(source_input(source)?);
            let reader = with_control(&raw const desc.control, |c| {
                M4bReader::open_source(bytes, c)
            })?;
            *slot = give(Decoder::new(
                reader,
                Some(Lease(desc.release, desc.context)),
                None,
            ));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_m4b_free = exr_m4b_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_free(m4b: *mut exr_m4b) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(m4b)?.reader.try_borrow_mut().is_ok() {
                drop(take(m4b));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_m4b_format = exr_m4b_format;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_format(m4b: *const exr_m4b) -> *const exr_m4b_info {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(null(), || Ok(get(m4b)?.info.as_ptr().cast_const())) }
}

const _: crate::contracts::exr_m4b_read = exr_m4b_read;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_read(
    m4b: *mut exr_m4b,
    first_frame: u64,
    frames: usize,
    output: *mut f32,
    read: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = crate::support::output(read)?;
            *slot = get(m4b)?.decode(first_frame, frames, output, control)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pcm_open = exr_pcm_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pcm_open(
    path: *const c_char,
    control: *const exr_control,
    out: *mut *mut exr_pcm,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let reader = with_control(control, |c| PcmReader::open(string(path)?, c))?;
            *slot = give(Decoder::new(reader, None, None));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pcm_open_source = exr_pcm_open_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pcm_open_source(
    source: *const exr_source,
    out: *mut *mut exr_pcm,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let desc = *input(source)?;
            let bytes = Arc::new(source_input(source)?);
            let reader = with_control(&raw const desc.control, |c| {
                PcmReader::open_source(bytes, c)
            })?;
            *slot = give(Decoder::new(
                reader,
                Some(Lease(desc.release, desc.context)),
                None,
            ));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pcm_free = exr_pcm_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pcm_free(pcm: *mut exr_pcm) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(pcm)?.reader.try_borrow_mut().is_ok() {
                drop(take(pcm));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pcm_format = exr_pcm_format;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pcm_format(pcm: *const exr_pcm) -> *const exr_pcm_info {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(null(), || Ok(get(pcm)?.info.as_ptr().cast_const())) }
}

const _: crate::contracts::exr_pcm_read = exr_pcm_read;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pcm_read(
    pcm: *mut exr_pcm,
    first_frame: u64,
    frames: usize,
    output: *mut f32,
    read: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = crate::support::output(read)?;
            *slot = get(pcm)?.decode(first_frame, frames, output, control)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pcm_create = exr_pcm_create;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pcm_create(
    input: *const exr_pcm_input,
    out: *mut *mut exr_pcm,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let host = versioned(input, &[size_of::<exr_pcm_input>()])?;
            if host.read.is_none() {
                return Err(Error::argument("Missing PCM provider"));
            }
            let i = host.info;
            let info = PcmInfo {
                sample_rate: i.sample_rate,
                channels: i.channels,
                channel_mask: i.channel_mask,
                frames: i.frames,
            };
            let control = Arc::new(AtomicPtr::default());
            let reader = PcmReader::create(
                info,
                Box::new(Provider {
                    input: host,
                    control: control.clone(),
                }),
            )?;
            *slot = give(Decoder::new(
                reader,
                Some(Lease(host.release, host.context)),
                Some(control),
            ));
            Ok(())
        })
    }
}

pub(crate) struct Inspection {
    metadata: Vec<exr_metadata_entry>,
    chapters: Vec<exr_audio_chapter>,
    mime: *const c_char,
    engine: M4bInspection,
    _arena: Arena,
}
impl Handle for exr_m4b_inspection {
    type Data = Inspection;
}
fn inspection_snapshot(engine: M4bInspection) -> Inspection {
    let mut a = Arena::default();
    let metadata = engine
        .metadata()
        .iter()
        .map(|x| exr_metadata_entry {
            key: a.string(&x.key),
            value: a.string(&x.value),
        })
        .collect();
    let chapters = engine
        .chapters()
        .iter()
        .map(|x| exr_audio_chapter {
            id: a.string(&x.id),
            title: a.string(&x.title),
            parent: x.parent.unwrap_or(usize::MAX),
            start_ms: x.start_ms,
            end_ms: x.end_ms,
        })
        .collect();
    let mime = a.optional(engine.cover().map(|x| x.media_type));
    Inspection {
        metadata,
        chapters,
        mime,
        engine,
        _arena: a,
    }
}
impl Handle for exr_stretch {
    type Data = RefCell<Stretch>;
}
fn busy<T>(_: T) -> Error {
    Error::argument("Reentrant stretch operation")
}
const _: crate::contracts::exr_m4b_inspect = exr_m4b_inspect;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_inspect(
    path: *const c_char,
    control: *const exr_control,
    out: *mut *mut exr_m4b_inspection,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let m = with_control(control, |c| M4bInspection::inspect(string(path)?, c))?;
            *slot = give(inspection_snapshot(m));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_m4b_inspect_source = exr_m4b_inspect_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_inspect_source(
    source: *const exr_source,
    out: *mut *mut exr_m4b_inspection,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let s = source_input(source)?;
            let m = with_control(&raw const input(source)?.control, |c| {
                M4bInspection::inspect_source(&s, c)
            })?;
            *slot = give(inspection_snapshot(m));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_m4b_inspection_free = exr_m4b_inspection_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_inspection_free(inspection: *mut exr_m4b_inspection) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            drop(take(inspection));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_m4b_inspection_duration = exr_m4b_inspection_duration;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_inspection_duration(inspection: *const exr_m4b_inspection) -> u64 {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(0, || Ok(get(inspection)?.engine.duration())) }
}

const _: crate::contracts::exr_m4b_inspection_metadata = exr_m4b_inspection_metadata;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_inspection_metadata(
    inspection: *const exr_m4b_inspection,
    count: *mut usize,
) -> *const exr_metadata_entry {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value(null(), || {
            set(count, 0);
            let v = &get(inspection)?.metadata;
            set(count, v.len());
            Ok(array_ptr(v))
        })
    }
}

const _: crate::contracts::exr_m4b_inspection_chapters = exr_m4b_inspection_chapters;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_inspection_chapters(
    inspection: *const exr_m4b_inspection,
    count: *mut usize,
) -> *const exr_audio_chapter {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value(null(), || {
            set(count, 0);
            let v = &get(inspection)?.chapters;
            set(count, v.len());
            Ok(array_ptr(v))
        })
    }
}

const _: crate::contracts::exr_m4b_inspection_cover = exr_m4b_inspection_cover;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_m4b_inspection_cover(
    inspection: *const exr_m4b_inspection,
    size: *mut usize,
    media_type: *mut *const c_char,
) -> *const c_void {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value(null(), || {
            set(size, 0);
            set(media_type, null());
            let m = get(inspection)?;
            if let Some(cover) = m.engine.cover() {
                set(size, cover.data.len());
                set(media_type, m.mime);
                Ok(array_ptr(&cover.data).cast())
            } else {
                Ok(null())
            }
        })
    }
}

const _: crate::contracts::exr_stretch_create = exr_stretch_create;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_stretch_create(
    sample_rate: u32,
    channels: u32,
    rate: f64,
    out: *mut *mut exr_stretch,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            *slot = give(RefCell::new(Stretch::create(sample_rate, channels, rate)?));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_stretch_free = exr_stretch_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_stretch_free(stretch: *mut exr_stretch) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(stretch)?.try_borrow_mut().is_ok() {
                drop(take(stretch));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_stretch_get = exr_stretch_get;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_stretch_get(
    stretch: *const exr_stretch,
    out: *mut exr_stretch_state,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let s = get(stretch)?.try_borrow().map_err(busy)?.get();
            *slot = exr_stretch_state {
                sample_rate: s.sample_rate,
                channels: s.channels,
                rate: s.rate,
                input_frames: s.input_frames,
                output_frames: s.output_frames,
                input_buffered: s.input_buffered,
                output_buffered: s.output_buffered,
                latency_frames: s.latency_frames,
                finished: s.finished.into(),
                drained: s.drained.into(),
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_stretch_push = exr_stretch_push;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_stretch_push(
    stretch: *mut exr_stretch,
    input: *const f32,
    frames: usize,
    accepted: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(accepted)?;
            let mut s = get(stretch)?.try_borrow_mut().map_err(busy)?;
            let n = sample_count(frames, s.get().channels)?;
            let data = slice(input, n, n)?;
            *slot = with_control(control, |c| s.push(data, frames, c))?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_stretch_pull = exr_stretch_pull;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_stretch_pull(
    stretch: *mut exr_stretch,
    output: *mut f32,
    frames: usize,
    read: *mut usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = crate::support::output(read)?;
            let mut s = get(stretch)?.try_borrow_mut().map_err(busy)?;
            let data = samples(output, sample_count(frames, s.get().channels)?)?;
            *slot = with_control(control, |c| s.pull(data, frames, c))?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_stretch_finish = exr_stretch_finish;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_stretch_finish(
    stretch: *mut exr_stretch,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            get(stretch)?.try_borrow_mut().map_err(busy)?.finish()
        })
    }
}

const _: crate::contracts::exr_stretch_reset = exr_stretch_reset;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_stretch_reset(
    stretch: *mut exr_stretch,
    rate: f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            get(stretch)?.try_borrow_mut().map_err(busy)?.reset(rate)
        })
    }
}
