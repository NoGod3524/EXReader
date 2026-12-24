// SPDX-License-Identifier: MIT

//! Host-driven audio playback state machine mirroring `exr_audio_player_*` in
//! `include/exr/audio.h` and `src/audio_player.c`.

use std::sync::{Arc, Mutex};

use exreader_core::error::{Error, Result};

use crate::timeline::{Audio, AudioPosition, AudioTrack, MAX_AUDIO_STRING_BYTES};

/// Playback command sent to an [`AudioBackend`] (`exr_audio_command_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCommandKind {
    /// Load `source` at `offset_ms` and `rate`, leaving playback paused.
    Load,
    /// Start or resume playback.
    Play,
    /// Pause playback.
    Pause,
    /// Seek within the currently loaded track.
    Seek,
    /// Change playback speed within `(0, 16]`.
    Rate,
    /// Close the backend before teardown.
    Close,
}

/// Command payload passed to [`AudioBackend::command`] (`exr_audio_command`).
#[derive(Debug, Clone)]
pub struct AudioCommand<'a> {
    /// Command discriminant.
    pub kind: AudioCommandKind,
    /// Track index in the owning [`Audio`] timeline.
    pub track: usize,
    /// Borrowed track metadata valid for the callback duration.
    pub source: &'a AudioTrack,
    /// Track-local target offset in milliseconds.
    pub offset_ms: u64,
    /// Monotonic command generation identifier.
    pub generation: u64,
    /// Target playback rate in `(0, 16]`.
    pub rate: f64,
}

/// Host playback provider trait mirroring `exr_audio_backend`.
pub trait AudioBackend: Send {
    /// Execute a player command synchronously.
    fn command(&mut self, cmd: &AudioCommand<'_>) -> Result<()>;

    /// Invoked once when the [`AudioPlayer`] is dropped (`exr_audio_backend::release`).
    fn release(&mut self) {}
}

/// Snapshot of current playback state (`exr_audio_playback`).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioPlayback {
    /// Global timeline position in milliseconds.
    pub time_ms: u64,
    /// Latest command generation.
    pub generation: u64,
    /// Track-local position.
    pub position: AudioPosition,
    /// Stable ID of the current track.
    pub track_id: String,
    /// Current playback rate in `(0, 16]`.
    pub rate: f64,
    /// Whether playback is currently active.
    pub playing: bool,
    /// Whether the backend failed and must be reloaded on next command.
    pub needs_reload: bool,
}

struct PlayerState {
    track: usize,
    offset: u64,
    generation: u64,
    rate: f64,
    playing: bool,
    loaded: bool,
    dirty: bool,
    touched: bool,
    busy: bool,
}

/// Audio player controller coordinating an [`Audio`] timeline and an
/// [`AudioBackend`] (`exr_audio_player`).
///
/// Uses interior locking so that a backend callback may safely inspect state
/// with [`Self::get`] while reentrant mutating operations fail with
/// [`exreader_core::error::Status::Argument`].
pub struct AudioPlayer {
    audio: Arc<Audio>,
    state: Mutex<PlayerState>,
    backend: Mutex<Box<dyn AudioBackend>>,
}

impl AudioPlayer {
    /// Create a player retaining `audio` (`exr_audio_player_create`).
    ///
    /// No backend commands are sent until the first [`Self::play`] call.
    pub fn create(audio: Arc<Audio>, backend: Box<dyn AudioBackend>) -> Self {
        Self {
            audio,
            state: Mutex::new(PlayerState {
                track: 0,
                offset: 0,
                generation: 0,
                rate: 1.0,
                playing: false,
                loaded: false,
                dirty: false,
                touched: false,
                busy: false,
            }),
            backend: Mutex::new(backend),
        }
    }

    /// Borrow the underlying immutable timeline.
    pub fn audio(&self) -> &Arc<Audio> {
        &self.audio
    }

    /// Read a consistent snapshot of playback state (`exr_audio_player_get`).
    pub fn get(&self) -> Result<AudioPlayback> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::argument("Audio player state lock poisoned"))?;
        let time_ms = self.audio.time(state.track, state.offset)?;
        Ok(AudioPlayback {
            time_ms,
            generation: state.generation,
            position: AudioPosition {
                track: state.track,
                offset_ms: state.offset,
            },
            track_id: self.audio.tracks()[state.track].id.clone(),
            rate: state.rate,
            playing: state.playing,
            needs_reload: state.dirty,
        })
    }

    /// Start or resume playback (`exr_audio_player_play`).
    ///
    /// If stopped at the end of a track, advances to the next track or wraps
    /// back to track 0 at the end of the timeline.
    pub fn play(&self) -> Result<()> {
        let (track, offset, rate) = {
            let state = self.lock_available()?;
            let tracks = self.audio.tracks();
            if state.offset == tracks[state.track].duration_ms {
                let next = if state.track + 1 < tracks.len() {
                    state.track + 1
                } else {
                    0
                };
                (next, 0, state.rate)
            } else {
                (state.track, state.offset, state.rate)
            }
        };
        self.apply_target(track, offset, rate, true)
    }

    /// Pause playback (`exr_audio_player_pause`).
    pub fn pause(&self) -> Result<()> {
        let (track, offset, rate, playing) = {
            let state = self.lock_available()?;
            (state.track, state.offset, state.rate, state.playing)
        };
        if !playing {
            return Ok(());
        }
        self.apply_target(track, offset, rate, false)
    }

    /// Seek to an absolute timeline timestamp (`exr_audio_player_seek`).
    pub fn seek(&self, time_ms: u64) -> Result<()> {
        let (rate, playing) = {
            let state = self.lock_available()?;
            (state.rate, state.playing)
        };
        let pos = self.audio.locate(time_ms)?;
        let keep_playing = playing && time_ms < self.audio.duration();
        self.apply_target(pos.track, pos.offset_ms, rate, keep_playing)
    }

    /// Set playback speed in `(0, 16]` (`exr_audio_player_rate`).
    pub fn rate(&self, rate: f64) -> Result<()> {
        let (track, offset, playing) = {
            let state = self.lock_available()?;
            (state.track, state.offset, state.playing)
        };
        if !rate.is_finite() || rate <= 0.0 || rate > 16.0 {
            return Err(Error::argument("Invalid audio playback rate"));
        }
        self.apply_target(track, offset, rate, playing)
    }

    /// Restore paused state by stable track ID (`exr_audio_player_restore`).
    pub fn restore(&self, track_id: &str, offset_ms: u64, rate: f64) -> Result<()> {
        let guard = self.lock_available()?;
        drop(guard);
        if !rate.is_finite() || rate <= 0.0 || rate > 16.0 {
            return Err(Error::argument("Invalid audio resume point"));
        }
        if track_id.is_empty() || track_id.len() > MAX_AUDIO_STRING_BYTES {
            return Err(Error::argument("Invalid audio resume track ID"));
        }
        let Some((idx, track)) = self
            .audio
            .tracks()
            .iter()
            .enumerate()
            .find(|(_, t)| t.id == track_id)
        else {
            return Err(Error::argument("Audio resume track is missing"));
        };
        if offset_ms > track.duration_ms {
            return Err(Error::argument("Audio resume point is past track end"));
        }
        self.apply_target(idx, offset_ms, rate, false)
    }

    /// Report actual backend progress (`exr_audio_player_report`).
    ///
    /// Stale generations, wrong tracks, backwards offsets, or `ended == true`
    /// before track end are rejected. A valid ended report advances to the next
    /// track or stops playback on the final track.
    pub fn report(&self, generation: u64, track: usize, offset_ms: u64, ended: bool) -> Result<()> {
        let advance_to = {
            let mut state = self.lock_available()?;
            let tracks = self.audio.tracks();
            if !state.loaded
                || state.dirty
                || generation != state.generation
                || track != state.track
                || offset_ms < state.offset
                || offset_ms > tracks[track].duration_ms
                || (ended && offset_ms != tracks[track].duration_ms)
            {
                return Err(Error::argument("Stale or invalid audio backend report"));
            }
            if ended {
                if track + 1 < tracks.len() {
                    Some((track + 1, state.rate, state.playing))
                } else {
                    if state.generation == u64::MAX {
                        return Err(Error::limit("Audio command generation exhausted"));
                    }
                    state.generation += 1;
                    state.playing = false;
                    state.offset = offset_ms;
                    None
                }
            } else {
                state.offset = offset_ms;
                None
            }
        };
        if let Some((next_track, rate, playing)) = advance_to {
            self.apply_target(next_track, 0, rate, playing)?;
        }
        Ok(())
    }

    fn lock_available(&self) -> Result<std::sync::MutexGuard<'_, PlayerState>> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::argument("Audio player state lock poisoned"))?;
        if state.busy {
            return Err(Error::argument("Missing or reentrant audio player"));
        }
        Ok(state)
    }

    fn send_command(
        &self,
        kind: AudioCommandKind,
        track: usize,
        offset_ms: u64,
        rate: f64,
        generation: u64,
    ) -> Result<()> {
        {
            let mut state = self
                .state
                .lock()
                .map_err(|_| Error::argument("Audio player state lock poisoned"))?;
            state.touched = true;
        }
        let source = &self.audio.tracks()[track];
        let cmd = AudioCommand {
            kind,
            track,
            source,
            offset_ms,
            generation,
            rate,
        };
        let result = {
            let mut backend = self
                .backend
                .lock()
                .map_err(|_| Error::argument("Audio backend lock poisoned"))?;
            backend.command(&cmd)
        };
        if let Err(mut err) = result {
            if err.message.is_empty() {
                "Audio backend command failed".clone_into(&mut err.message);
            }
            {
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| Error::argument("Audio player state lock poisoned"))?;
                state.playing = false;
                state.loaded = false;
                state.dirty = true;
                state.generation = generation;
            }
            if kind != AudioCommandKind::Pause {
                let pause_cmd = AudioCommand {
                    kind: AudioCommandKind::Pause,
                    track,
                    source,
                    offset_ms,
                    generation,
                    rate,
                };
                if let Ok(mut backend) = self.backend.lock() {
                    let _ = backend.command(&pause_cmd);
                }
            }
            return Err(err);
        }
        Ok(())
    }

    fn apply_target(&self, track: usize, offset: u64, rate: f64, playing: bool) -> Result<()> {
        let (generation, touched, loaded, dirty, cur_track, cur_offset, cur_rate, cur_playing) = {
            let mut state = self.lock_available()?;
            if state.generation == u64::MAX {
                return Err(Error::limit("Audio command generation exhausted"));
            }
            if !state.dirty
                && track == state.track
                && offset == state.offset
                && rate.to_bits() == state.rate.to_bits()
                && playing == state.playing
            {
                return Ok(());
            }
            let generation = state.generation + 1;
            state.busy = true;
            (
                generation,
                state.touched,
                state.loaded,
                state.dirty,
                state.track,
                state.offset,
                state.rate,
                state.playing,
            )
        };

        let mut result = Ok(());
        if touched || playing {
            let load = !loaded || dirty || track != cur_track;
            if load {
                result = self.send_command(AudioCommandKind::Load, track, offset, rate, generation);
            } else {
                if cur_playing && !playing {
                    result =
                        self.send_command(AudioCommandKind::Pause, track, offset, rate, generation);
                }
                if result.is_ok() && offset != cur_offset {
                    result =
                        self.send_command(AudioCommandKind::Seek, track, offset, rate, generation);
                }
                if result.is_ok() && rate.to_bits() != cur_rate.to_bits() {
                    result =
                        self.send_command(AudioCommandKind::Rate, track, offset, rate, generation);
                }
            }
            if result.is_ok() && playing && (load || !cur_playing) {
                result = self.send_command(AudioCommandKind::Play, track, offset, rate, generation);
            }
        }

        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::argument("Audio player state lock poisoned"))?;
        state.busy = false;
        result?;
        if touched || playing {
            state.loaded = true;
        }
        state.track = track;
        state.offset = offset;
        state.rate = rate;
        state.playing = playing;
        state.generation = generation;
        state.dirty = false;
        Ok(())
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        let snapshot = if let Ok(mut state) = self.state.lock() {
            state.busy = true;
            state
                .touched
                .then_some((state.track, state.offset, state.generation, state.rate))
        } else {
            None
        };
        if let Ok(mut backend) = self.backend.lock() {
            if let Some((track, offset_ms, generation, rate)) = snapshot {
                let cmd = AudioCommand {
                    kind: AudioCommandKind::Close,
                    track,
                    source: &self.audio.tracks()[track],
                    offset_ms,
                    generation,
                    rate,
                };
                let _ = backend.command(&cmd);
            }
            backend.release();
        }
    }
}
