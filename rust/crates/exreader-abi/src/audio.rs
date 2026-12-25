// SPDX-License-Identifier: MIT
//! Immutable timeline views retained by each player. Command callbacks can
//! query playback during all transitions, including the final CLOSE.
use crate::{raw::*, support::*};
use exreader_audio::*;
use exreader_core::error::{Error, Result};
use std::{
    cell::{Cell, Ref, RefCell},
    ffi::{c_char, c_int},
    ptr::null,
    sync::Arc,
};

pub(crate) struct Timeline {
    audio: Arc<Audio>,
    arena: Arena,
    title: *const c_char,
    tracks: Vec<exr_audio_track>,
    chapters: Vec<exr_audio_chapter>,
    syncs: Vec<exr_audio_sync>,
}
// SAFETY: pointers refer solely to immutable, owned allocations in arena.
// No mutation or host callbacks are permitted on those allocations.
unsafe impl Send for Timeline {}
// SAFETY: the same immutable allocations remain valid until the last Arc drops.
unsafe impl Sync for Timeline {}
impl Handle for exr_audio {
    type Data = Arc<Timeline>;
}

fn timeline(audio: Audio) -> Timeline {
    let mut arena = Arena::default();
    let title = arena.string(audio.title());
    let tracks = audio
        .tracks()
        .iter()
        .map(|x| exr_audio_track {
            id: arena.string(&x.id),
            uri: arena.string(&x.uri),
            media_type: arena.string(&x.media_type),
            duration_ms: x.duration_ms,
        })
        .collect();
    let chapters = audio
        .chapters()
        .iter()
        .map(|x| exr_audio_chapter {
            id: arena.string(&x.id),
            title: arena.string(&x.title),
            parent: x.parent.unwrap_or(usize::MAX),
            start_ms: x.start_ms,
            end_ms: x.end_ms,
        })
        .collect();
    let syncs = audio
        .syncs()
        .iter()
        .map(|x| exr_audio_sync {
            part_id: arena.string(&x.part_id),
            start: x.start,
            end: x.end,
            start_ms: x.start_ms,
            end_ms: x.end_ms,
        })
        .collect();
    Timeline {
        audio: Arc::new(audio),
        arena,
        title,
        tracks,
        chapters,
        syncs,
    }
}

unsafe fn copy_input(i: exr_audio_input) -> Result<AudioInput> {
    let mut budget = MAX_AUDIO_STRING_BUDGET;
    let mut copy = |ptr| -> Result<String> {
        // SAFETY: valid nullable C strings for the duration of create.
        let text = unsafe { optional(ptr)? }.unwrap_or_default();
        if text.len() > MAX_AUDIO_STRING_BYTES || text.len() >= budget {
            return Err(Error::limit("Audio string exceeds budget"));
        }
        budget -= text.len() + 1;
        Ok(text.to_owned())
    };
    // SAFETY: the host supplies the declared arrays. Check caps before allocation.
    unsafe {
        let tracks = slice(i.tracks, i.track_count, MAX_AUDIO_TRACKS)?;
        let chapters = slice(i.chapters, i.chapter_count, MAX_AUDIO_CHAPTERS)?;
        let sync = slice(i.sync, i.sync_count, MAX_AUDIO_SYNCS)?;
        Ok(AudioInput {
            title: copy(i.title)?,
            tracks: tracks
                .iter()
                .map(|x| {
                    Ok(AudioTrack::new(
                        copy(x.id)?,
                        copy(x.uri)?,
                        copy(x.media_type)?,
                        x.duration_ms,
                    ))
                })
                .collect::<Result<_>>()?,
            chapters: chapters
                .iter()
                .map(|x| {
                    Ok(AudioChapter::new(
                        copy(x.id)?,
                        copy(x.title)?,
                        (x.parent != usize::MAX).then_some(x.parent),
                        x.start_ms,
                        x.end_ms,
                    ))
                })
                .collect::<Result<_>>()?,
            sync: sync
                .iter()
                .map(|x| {
                    Ok(AudioSync::new(
                        copy(x.part_id)?,
                        x.start,
                        x.end,
                        x.start_ms,
                        x.end_ms,
                    ))
                })
                .collect::<Result<_>>()?,
        })
    }
}
fn position(p: AudioPosition) -> exr_audio_position {
    exr_audio_position {
        track: p.track,
        offset_ms: p.offset_ms,
    }
}
struct Backend {
    host: exr_audio_backend,
    timeline: Arc<Timeline>,
}
// SAFETY: serialized synchronous host callbacks on the caller's thread.
// The SDK never dispatches this backend onto a worker thread.
unsafe impl Send for Backend {}
impl AudioBackend for Backend {
    fn command(&mut self, cmd: &AudioCommand<'_>) -> Result<()> {
        let kind = match cmd.kind {
            AudioCommandKind::Load => EXR_AUDIO_LOAD,
            AudioCommandKind::Play => EXR_AUDIO_PLAY,
            AudioCommandKind::Pause => EXR_AUDIO_PAUSE,
            AudioCommandKind::Seek => EXR_AUDIO_SEEK,
            AudioCommandKind::Rate => EXR_AUDIO_RATE,
            AudioCommandKind::Close => EXR_AUDIO_CLOSE,
        };
        let c = exr_audio_command {
            kind,
            track: cmd.track,
            source: &self.timeline.tracks[cmd.track],
            offset_ms: cmd.offset_ms,
            generation: cmd.generation,
            rate: cmd.rate,
        };
        let mut err = exr_error::default();
        let call = self
            .host
            .command
            .ok_or_else(|| Error::argument("Missing audio command"))?;
        // SAFETY: retained context and track remain live through this synchronous call.
        callback(
            unsafe { call(self.host.context, &raw const c, &raw mut err) },
            &err,
        )
    }
    fn release(&mut self) {
        if let Some(release) = self.host.release.take() {
            // SAFETY: successful creation transferred context ownership exactly once.
            unsafe { release(self.host.context) };
        }
    }
}
pub(crate) struct Player {
    engine: RefCell<Option<AudioPlayer>>,
    closing: Cell<Option<exr_audio_playback>>,
    timeline: Arc<Timeline>,
}
impl Handle for exr_audio_player {
    type Data = Player;
}
impl Player {
    fn engine(&self) -> Result<Ref<'_, AudioPlayer>> {
        Ref::filter_map(self.engine.borrow(), Option::as_ref)
            .map_err(|_| Error::argument("Player closing"))
    }
    fn state(&self) -> Result<exr_audio_playback> {
        if let Some(state) = self.closing.get() {
            return Ok(state);
        }
        let p = self.engine()?.get()?;
        Ok(exr_audio_playback {
            time_ms: p.time_ms,
            generation: p.generation,
            position: position(p.position),
            track_id: self.timeline.tracks[p.position.track].id,
            rate: p.rate,
            playing: p.playing.into(),
            needs_reload: p.needs_reload.into(),
        })
    }
    fn close(&self) -> bool {
        if self.closing.get().is_some() {
            return false;
        }
        let snapshot = self.state().ok();
        let Ok(mut slot) = self.engine.try_borrow_mut() else {
            return false;
        };
        let Some(engine) = slot.take() else {
            return false;
        };
        self.closing.set(snapshot);
        drop(slot);
        drop(engine);
        true
    }
}
const _: crate::contracts::exr_audio_create = exr_audio_create;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_create(
    input: *const exr_audio_input,
    control: *const exr_control,
    out: *mut *mut exr_audio,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let i = versioned(input, &[size_of::<exr_audio_input>()])?;
            let audio = controlled(control, |c| Audio::create(&copy_input(i)?, c))?;
            *out = give(Arc::new(timeline(audio)));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_free = exr_audio_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_free(audio: *mut exr_audio) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            drop(take(audio));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_title = exr_audio_title;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_title(audio: *const exr_audio) -> *const c_char {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(c"".as_ptr(), || Ok(get(audio)?.title)) }
}

const _: crate::contracts::exr_audio_duration = exr_audio_duration;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_duration(audio: *const exr_audio) -> u64 {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { value(0, || Ok(get(audio)?.audio.duration())) }
}

const _: crate::contracts::exr_audio_tracks = exr_audio_tracks;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_tracks(
    audio: *const exr_audio,
    count: *mut usize,
) -> *const exr_audio_track {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value(null(), || {
            set(count, 0);
            let v = &get(audio)?.tracks;
            set(count, v.len());
            Ok(array_ptr(v))
        })
    }
}

const _: crate::contracts::exr_audio_chapters = exr_audio_chapters;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_chapters(
    audio: *const exr_audio,
    count: *mut usize,
) -> *const exr_audio_chapter {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value(null(), || {
            set(count, 0);
            let v = &get(audio)?.chapters;
            set(count, v.len());
            Ok(array_ptr(v))
        })
    }
}

const _: crate::contracts::exr_audio_syncs = exr_audio_syncs;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_syncs(
    audio: *const exr_audio,
    count: *mut usize,
) -> *const exr_audio_sync {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value(null(), || {
            set(count, 0);
            let v = &get(audio)?.syncs;
            set(count, v.len());
            Ok(array_ptr(v))
        })
    }
}

const _: crate::contracts::exr_audio_memory_size = exr_audio_memory_size;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_memory_size(audio: *const exr_audio) -> usize {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value(0, || {
            let t = get(audio)?;
            Ok(size_of::<Timeline>()
                + t.audio.memory_size()
                + t.arena.size()
                + t.tracks.capacity() * size_of::<exr_audio_track>()
                + t.chapters.capacity() * size_of::<exr_audio_chapter>()
                + t.syncs.capacity() * size_of::<exr_audio_sync>())
        })
    }
}

const _: crate::contracts::exr_audio_locate = exr_audio_locate;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_locate(
    audio: *const exr_audio,
    time_ms: u64,
    out: *mut exr_audio_position,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let p = output(out)?;
            p.track = usize::MAX;
            *p = position(get(audio)?.audio.locate(time_ms)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_time = exr_audio_time;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_time(
    audio: *const exr_audio,
    track: usize,
    offset_ms: u64,
    time_ms: *mut u64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let t = output(time_ms)?;
            *t = get(audio)?.audio.time(track, offset_ms)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_sync_at = exr_audio_sync_at;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_sync_at(
    audio: *const exr_audio,
    time_ms: u64,
    from: usize,
    control: *const exr_control,
    index: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let i = output(index)?;
            *i = usize::MAX;
            *i = with_control(control, |c| get(audio)?.audio.sync_at(time_ms, from, c))?
                .unwrap_or(usize::MAX);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_sync_text = exr_audio_sync_text;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_sync_text(
    audio: *const exr_audio,
    part_id: *const c_char,
    start: usize,
    end: usize,
    from: usize,
    control: *const exr_control,
    index: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let i = output(index)?;
            *i = usize::MAX;
            *i = with_control(control, |c| {
                get(audio)?
                    .audio
                    .sync_text(string(part_id)?, start, end, from, c)
            })?
            .unwrap_or(usize::MAX);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_player_create = exr_audio_player_create;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_create(
    audio: *mut exr_audio,
    backend: *const exr_audio_backend,
    out: *mut *mut exr_audio_player,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let timeline = get(audio)?.clone();
            let host = versioned(backend, &[size_of::<exr_audio_backend>()])?;
            if host.command.is_none() {
                return Err(Error::argument("Missing audio command"));
            }
            let engine = AudioPlayer::create(
                timeline.audio.clone(),
                Box::new(Backend {
                    host,
                    timeline: timeline.clone(),
                }),
            );
            *slot = give(Player {
                engine: RefCell::new(Some(engine)),
                closing: Cell::new(None),
                timeline,
            });
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_player_free = exr_audio_player_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_free(player: *mut exr_audio_player) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(player)?.close() {
                drop(take(player));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_player_get = exr_audio_player_get;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_get(
    player: *const exr_audio_player,
    out: *mut exr_audio_playback,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            *slot = get(player)?.state()?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_audio_player_play = exr_audio_player_play;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_play(
    player: *mut exr_audio_player,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || get(player)?.engine()?.play()) }
}

const _: crate::contracts::exr_audio_player_pause = exr_audio_player_pause;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_pause(
    player: *mut exr_audio_player,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || get(player)?.engine()?.pause()) }
}

const _: crate::contracts::exr_audio_player_seek = exr_audio_player_seek;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_seek(
    player: *mut exr_audio_player,
    time_ms: u64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || get(player)?.engine()?.seek(time_ms)) }
}

const _: crate::contracts::exr_audio_player_rate = exr_audio_player_rate;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_rate(
    player: *mut exr_audio_player,
    rate: f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || get(player)?.engine()?.rate(rate)) }
}

const _: crate::contracts::exr_audio_player_restore = exr_audio_player_restore;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_restore(
    player: *mut exr_audio_player,
    track_id: *const c_char,
    offset_ms: u64,
    rate: f64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            get(player)?
                .engine()?
                .restore(string(track_id)?, offset_ms, rate)
        })
    }
}

const _: crate::contracts::exr_audio_player_report = exr_audio_player_report;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_player_report(
    player: *mut exr_audio_player,
    generation: u64,
    track: usize,
    offset_ms: u64,
    ended: c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            get(player)?
                .engine()?
                .report(generation, track, offset_ms, ended != 0)
        })
    }
}
