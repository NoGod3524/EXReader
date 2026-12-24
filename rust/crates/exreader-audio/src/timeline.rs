// SPDX-License-Identifier: MIT

//! Immutable host-defined audio timeline mirroring `exr_audio_*` in
//! `include/exr/audio.h` and `src/audio.c`.

use std::collections::HashSet;

use exreader_core::error::{Control, Error, Result, Stage, check_cancelled, poll_control};

/// Maximum string byte length for audio metadata fields.
pub const MAX_AUDIO_STRING_BYTES: usize = 65_536;
/// Maximum combined byte budget for all timeline strings.
pub const MAX_AUDIO_STRING_BUDGET: usize = 16 * 1024 * 1024;
/// Maximum number of tracks in a timeline.
pub const MAX_AUDIO_TRACKS: usize = 10_000;
/// Maximum number of chapters in a timeline.
pub const MAX_AUDIO_CHAPTERS: usize = 100_000;
/// Maximum number of sync ranges in a timeline.
pub const MAX_AUDIO_SYNCS: usize = 1_000_000;
/// Maximum fixed table payload budget (128 MiB).
pub const MAX_AUDIO_TABLE_BYTES: usize = 128 * 1024 * 1024;

/// Audio track descriptor (`exr_audio_track`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrack {
    /// Stable track identifier; empty generates `"track-<index+1>"`.
    pub id: String,
    /// Opaque host URI (not resolved by the engine).
    pub uri: String,
    /// Declared MIME media type.
    pub media_type: String,
    /// Track duration in milliseconds (must be non-zero).
    pub duration_ms: u64,
}

impl AudioTrack {
    /// Construct a new audio track descriptor.
    pub fn new(
        id: impl Into<String>,
        uri: impl Into<String>,
        media_type: impl Into<String>,
        duration_ms: u64,
    ) -> Self {
        Self {
            id: id.into(),
            uri: uri.into(),
            media_type: media_type.into(),
            duration_ms,
        }
    }
}

/// Audio chapter node (`exr_audio_chapter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioChapter {
    /// Stable chapter identifier; empty generates `"chapter-<index+1>"`.
    pub id: String,
    /// Display title.
    pub title: String,
    /// Parent chapter index (`None` for root chapters, matching `SIZE_MAX`).
    pub parent: Option<usize>,
    /// Inclusive start timestamp in milliseconds.
    pub start_ms: u64,
    /// Exclusive end timestamp in milliseconds (`u64::MAX` when unknown in inspections).
    pub end_ms: u64,
}

impl AudioChapter {
    /// Construct a new audio chapter descriptor.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        parent: Option<usize>,
        start_ms: u64,
        end_ms: u64,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            parent,
            start_ms,
            end_ms,
        }
    }
}

/// Audio-to-text synchronization range (`exr_audio_sync`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSync {
    /// Arbitrary host text-part or fixed-page identifier.
    pub part_id: String,
    /// Inclusive start UTF-8 byte offset within `part_id`.
    pub start: usize,
    /// Exclusive end UTF-8 byte offset within `part_id`.
    pub end: usize,
    /// Inclusive start timestamp in milliseconds.
    pub start_ms: u64,
    /// Exclusive end timestamp in milliseconds.
    pub end_ms: u64,
}

impl AudioSync {
    /// Construct a new synchronization entry.
    pub fn new(
        part_id: impl Into<String>,
        start: usize,
        end: usize,
        start_ms: u64,
        end_ms: u64,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            start,
            end,
            start_ms,
            end_ms,
        }
    }
}

/// Input specification for constructing an [`Audio`] timeline (`exr_audio_input`).
#[derive(Debug, Clone, Default)]
pub struct AudioInput {
    /// Timeline title.
    pub title: String,
    /// Concatenated tracks defining the timeline.
    pub tracks: Vec<AudioTrack>,
    /// Optional hierarchical chapters.
    pub chapters: Vec<AudioChapter>,
    /// Optional text/audio synchronization intervals.
    pub sync: Vec<AudioSync>,
}

/// Track-local playback position (`exr_audio_position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPosition {
    /// Zero-based track index.
    pub track: usize,
    /// Offset from the start of `track` in milliseconds.
    pub offset_ms: u64,
}

/// Immutable host-defined audio timeline (`exr_audio`).
#[derive(Debug, Clone)]
pub struct Audio {
    title: String,
    tracks: Vec<AudioTrack>,
    starts: Vec<u64>,
    chapters: Vec<AudioChapter>,
    sync: Vec<AudioSync>,
    duration: u64,
    memory_bytes: usize,
}

fn copy_checked_string(input: &str, strings: &mut usize) -> Result<String> {
    let n = input.len();
    if n > MAX_AUDIO_STRING_BYTES || n + 1 > MAX_AUDIO_STRING_BUDGET.saturating_sub(*strings) {
        return Err(Error::limit("Audio metadata exceeds string budget"));
    }
    *strings += n + 1;
    Ok(input.to_owned())
}

fn validate_raw_utf8(bytes: &[u8]) -> Result<&str> {
    if bytes.len() > MAX_AUDIO_STRING_BYTES {
        return Err(Error::limit("Audio text part ID exceeds budget"));
    }
    std::str::from_utf8(bytes).map_err(|_| Error::encoding("Invalid audio text part UTF-8"))
}

impl Audio {
    /// Validate and build an immutable audio timeline (`exr_audio_create`).
    pub fn create(input: &AudioInput, control: Option<&Control<'_>>) -> Result<Self> {
        if input.tracks.is_empty() {
            return Err(Error::argument("Missing audio input tracks"));
        }
        if input.tracks.len() > MAX_AUDIO_TRACKS
            || input.chapters.len() > MAX_AUDIO_CHAPTERS
            || input.sync.len() > MAX_AUDIO_SYNCS
        {
            return Err(Error::limit("Audio table count exceeds budget"));
        }
        let table_bytes = size_of::<Self>()
            .saturating_add(
                input
                    .tracks
                    .len()
                    .saturating_mul(size_of::<AudioTrack>() + size_of::<u64>()),
            )
            .saturating_add(
                input
                    .chapters
                    .len()
                    .saturating_mul(size_of::<AudioChapter>()),
            )
            .saturating_add(input.sync.len().saturating_mul(size_of::<AudioSync>()));
        if table_bytes > MAX_AUDIO_TABLE_BYTES {
            return Err(Error::limit("Audio table payload exceeds budget"));
        }
        check_cancelled(control)?;

        let mut strings = 0usize;
        let title = copy_checked_string(&input.title, &mut strings)?;

        let mut tracks = Vec::with_capacity(input.tracks.len());
        let mut starts = Vec::with_capacity(input.tracks.len());
        let mut seen_track_ids = HashSet::with_capacity(input.tracks.len());
        let mut duration = 0u64;

        for (i, t) in input.tracks.iter().enumerate() {
            poll_control(control, Stage::Read, i as u64, input.tracks.len() as u64)?;
            if t.duration_ms == 0 || t.duration_ms > u64::MAX - duration {
                return Err(Error::argument("Invalid/overflowing audio duration"));
            }
            starts.push(duration);
            duration += t.duration_ms;

            let generated;
            let raw_id = if t.id.is_empty() {
                generated = format!("track-{}", i + 1);
                generated.as_str()
            } else {
                t.id.as_str()
            };
            let id = copy_checked_string(raw_id, &mut strings)?;
            let uri = copy_checked_string(&t.uri, &mut strings)?;
            let media_type = copy_checked_string(&t.media_type, &mut strings)?;
            if !seen_track_ids.insert(id.clone()) {
                return Err(Error::argument("Duplicate audio track/chapter ID"));
            }
            tracks.push(AudioTrack {
                id,
                uri,
                media_type,
                duration_ms: t.duration_ms,
            });
        }

        let mut chapters: Vec<AudioChapter> = Vec::with_capacity(input.chapters.len());
        let mut seen_chapter_ids = HashSet::with_capacity(input.chapters.len());
        for (i, c) in input.chapters.iter().enumerate() {
            if i.trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            if c.start_ms >= c.end_ms || c.end_ms > duration {
                return Err(Error::argument("Invalid audio chapter range/parent"));
            }
            if let Some(parent) = c.parent {
                if parent >= i {
                    return Err(Error::argument("Invalid audio chapter range/parent"));
                }
                let p = &chapters[parent];
                if c.start_ms < p.start_ms || c.end_ms > p.end_ms {
                    return Err(Error::argument("Invalid audio chapter range/parent"));
                }
            }
            let generated;
            let raw_id = if c.id.is_empty() {
                generated = format!("chapter-{}", i + 1);
                generated.as_str()
            } else {
                c.id.as_str()
            };
            let id = copy_checked_string(raw_id, &mut strings)?;
            let chapter_title = copy_checked_string(&c.title, &mut strings)?;
            if !seen_chapter_ids.insert(id.clone()) {
                return Err(Error::argument("Duplicate audio track/chapter ID"));
            }
            chapters.push(AudioChapter {
                id,
                title: chapter_title,
                parent: c.parent,
                start_ms: c.start_ms,
                end_ms: c.end_ms,
            });
        }

        let mut sync = Vec::with_capacity(input.sync.len());
        for (i, s) in input.sync.iter().enumerate() {
            if i.trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            if s.part_id.is_empty()
                || s.start >= s.end
                || s.start_ms >= s.end_ms
                || s.end_ms > duration
            {
                return Err(Error::argument("Invalid audio/text synchronization range"));
            }
            let part_id = copy_checked_string(&s.part_id, &mut strings)?;
            sync.push(AudioSync {
                part_id,
                start: s.start,
                end: s.end,
                start_ms: s.start_ms,
                end_ms: s.end_ms,
            });
        }

        check_cancelled(control)?;
        Ok(Self {
            title,
            tracks,
            starts,
            chapters,
            sync,
            duration,
            memory_bytes: table_bytes.saturating_add(strings),
        })
    }

    /// Timeline title (`exr_audio_title`).
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Total concatenated duration in milliseconds (`exr_audio_duration`).
    pub fn duration(&self) -> u64 {
        self.duration
    }

    /// Ordered timeline tracks (`exr_audio_tracks`).
    pub fn tracks(&self) -> &[AudioTrack] {
        &self.tracks
    }

    /// Hierarchical chapters (`exr_audio_chapters`).
    pub fn chapters(&self) -> &[AudioChapter] {
        &self.chapters
    }

    /// Synchronization intervals (`exr_audio_syncs`).
    pub fn syncs(&self) -> &[AudioSync] {
        &self.sync
    }

    /// Estimated heap/table footprint in bytes (`exr_audio_memory_size`).
    pub fn memory_size(&self) -> usize {
        self.memory_bytes
    }

    /// Map a global timestamp to `(track, offset_ms)` (`exr_audio_locate`).
    ///
    /// Boundary timestamps select the next track; `time_ms == duration()`
    /// maps to final EOF `(last_track, last_track.duration_ms)`.
    pub fn locate(&self, time_ms: u64) -> Result<AudioPosition> {
        if time_ms > self.duration {
            return Err(Error::argument("Invalid audio timeline position"));
        }
        let mut low = 0usize;
        let mut high = self.tracks.len();
        while low < high {
            let mid = low + (high - low) / 2;
            if self.starts[mid] <= time_ms {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let track = low - 1;
        Ok(AudioPosition {
            track,
            offset_ms: time_ms - self.starts[track],
        })
    }

    /// Convert a track-local `(track, offset_ms)` position into a global
    /// timestamp (`exr_audio_time`).
    pub fn time(&self, track: usize, offset_ms: u64) -> Result<u64> {
        let Some(entry) = self.tracks.get(track) else {
            return Err(Error::argument("Invalid track-local audio position"));
        };
        if offset_ms > entry.duration_ms {
            return Err(Error::argument("Invalid track-local audio position"));
        }
        Ok(self.starts[track] + offset_ms)
    }

    /// Find the next sync interval starting at `from` covering `time_ms`
    /// (`exr_audio_sync_at`). Returns `Ok(None)` on miss (matching `SIZE_MAX`).
    pub fn sync_at(
        &self,
        time_ms: u64,
        from: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        if time_ms > self.duration || from > self.sync.len() {
            return Err(Error::argument("Invalid audio sync query"));
        }
        check_cancelled(control)?;
        for i in from..self.sync.len() {
            if (i - from).trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            if time_ms >= self.sync[i].start_ms && time_ms < self.sync[i].end_ms {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    /// Find the next sync interval starting at `from` overlapping text range
    /// `[start, end)` in `part_id` (`exr_audio_sync_text`).
    ///
    /// A zero-width query (`start == end`) matches intervals containing `start`.
    /// Returns `Ok(None)` on miss (matching `SIZE_MAX`).
    pub fn sync_text(
        &self,
        part_id: &str,
        start: usize,
        end: usize,
        from: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        self.sync_text_bytes(part_id.as_bytes(), start, end, from, control)
    }

    /// Raw-byte variant of [`Self::sync_text`] that explicitly rejects invalid
    /// UTF-8 part IDs with [`exreader_core::error::Status::Encoding`].
    pub fn sync_text_bytes(
        &self,
        part_id: &[u8],
        start: usize,
        end: usize,
        from: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        if part_id.is_empty() || start > end || from > self.sync.len() {
            return Err(Error::argument("Invalid text/audio sync query"));
        }
        let part = validate_raw_utf8(part_id)?;
        check_cancelled(control)?;
        for i in from..self.sync.len() {
            if (i - from).trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            let s = &self.sync[i];
            let overlaps = if start == end {
                s.start <= start && start < s.end
            } else {
                s.start < end && start < s.end
            };
            if s.part_id == part && overlaps {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }
}
