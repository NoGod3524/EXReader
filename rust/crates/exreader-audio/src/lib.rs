// SPDX-License-Identifier: MIT

//! Safe pure-Rust audio subsystem mirroring all 76 APIs in `include/exr/audio.h`.
//!
//! # Feature gates
//!
//! - `mp3` (default ON): pure-Rust MPEG-1/2/2.5 Layer III decoding via `symphonia` (MPL-2.0).
//! - `aac` (default ON): pure-Rust ADTS AAC & ISO-BMFF M4A/M4B decoding via
//!   `rusty_aac` (Apache-2.0, `default-features = false` scalar safe build; covers
//!   AAC-LC, HE-AAC v1 SBR, and HE-AAC v2 PS). Note: the C SDK defaults
//!   `EXR_ENABLE_AAC=OFF`; disable this feature with `--no-default-features` to
//!   mirror that configuration.
//! - `native-output` (default OFF): optional system audio endpoint via `cpal`
//!   (Apache-2.0; WASAPI on Windows, CoreAudio on macOS, ALSA on Linux). Automated
//!   tests use [`MemoryOutput`] and [`SilentOutput`] and never open hardware devices.
//!
//! Native RIFF/WAVE decoding, raw FLAC decoding, ISO-BMFF metadata/chapter/cover
//! inspection, timeline/sync queries, playback controller, PCM streaming, and
//! WSOLA pitch-preserving time stretch are always available with zero external
//! codec dependencies.

pub mod aac;
mod bmff;
pub mod flac;
pub mod m4b;
pub mod m4b_metadata;
pub mod mp3;
pub mod output;
pub mod pcm;
pub mod player;
pub mod stretch;
pub mod timeline;
pub mod wave;

/// Audio module version matching `EXR_AUDIO_VERSION` in `include/exr/audio.h`.
pub const AUDIO_VERSION: &str = "3.33.0";

pub use aac::{AacInfo, AacReader, aac_available};
pub use flac::{FlacInfo, FlacReader, UNKNOWN_FRAMES};
pub use m4b::{M4bInfo, M4bReader, m4b_available};
pub use m4b_metadata::{M4bCover, M4bInspection};
pub use mp3::{Mp3Info, Mp3Reader, mp3_available};
pub use output::{
    AudioOutput, AudioOutputBackend, MemoryOutput, MemoryOutputState, OutputWriteError,
    SilentOutput, audio_output_backend, f32_to_pcm16,
};
pub use pcm::{PcmInfo, PcmProvider, PcmReader};
pub use player::{AudioBackend, AudioCommand, AudioCommandKind, AudioPlayback, AudioPlayer};
pub use stretch::{Stretch, StretchState};
pub use timeline::{
    Audio, AudioChapter, AudioInput, AudioPosition, AudioSync, AudioTrack, MAX_AUDIO_CHAPTERS,
    MAX_AUDIO_STRING_BUDGET, MAX_AUDIO_STRING_BYTES, MAX_AUDIO_SYNCS, MAX_AUDIO_TABLE_BYTES,
    MAX_AUDIO_TRACKS,
};
pub use wave::{MAX_AUDIO_READ_FRAMES, WaveInfo, WaveReader};
