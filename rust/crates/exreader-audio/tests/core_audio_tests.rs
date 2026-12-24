// SPDX-License-Identifier: MIT

//! Integration tests for timeline, player, WAVE, FLAC, PCM, WSOLA stretch,
//! and deterministic output sinks mirroring `tests/test_{audio,audio_player,wave,flac,pcm,stretch,audio_output}.c`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use exreader_audio::{
    Audio, AudioBackend, AudioChapter, AudioCommand, AudioCommandKind, AudioInput, AudioOutput,
    AudioPlayer, AudioSync, AudioTrack, FlacReader, MAX_AUDIO_CHAPTERS, MAX_AUDIO_SYNCS,
    MAX_AUDIO_TRACKS, MemoryOutput, PcmInfo, PcmProvider, PcmReader, SilentOutput, Stretch,
    UNKNOWN_FRAMES, WaveReader, audio_output_backend,
};
use exreader_core::error::{Control, Error, Result, Stage, Status};
use exreader_core::source::{ByteSource, MemorySource};

fn repo_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
}

fn near(a: f32, b: f64) {
    assert!(
        (f64::from(a) - b).abs() < 1e-6,
        "expected {b}, got {a} (diff={})",
        (f64::from(a) - b).abs()
    );
}

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("exreader_audio_tests");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("{}_{name}", std::process::id()))
}

// ---------------------------------------------------------------------------
// test_audio.c
// ---------------------------------------------------------------------------

#[test]
fn audio_timeline_and_sync_semantics() {
    let input = AudioInput {
        title: "Audio".to_owned(),
        tracks: vec![
            AudioTrack::new("first", "opaque:source", "audio/custom", 1_000),
            AudioTrack::new("", "https://host/chapter", "audio/mpeg", 2_000),
        ],
        chapters: vec![
            AudioChapter::new("whole", "Book", None, 0, 3_000),
            AudioChapter::new("", "Opening", Some(0), 0, 1_000),
            AudioChapter::new("", "Second", Some(0), 1_000, 3_000),
        ],
        sync: vec![
            AudioSync::new("part-a", 0, 3, 0, 500),
            AudioSync::new("part-b", 7, 12, 250, 1_500),
            AudioSync::new("part-a", 3, 6, 1_000, 3_000),
        ],
    };
    let a = Audio::create(&input, None).expect("create audio");
    assert_eq!(a.title(), "Audio");
    assert_eq!(a.duration(), 3_000);
    assert!(a.memory_size() > size_of::<AudioInput>());
    assert_eq!(a.tracks().len(), 2);
    assert_eq!(a.tracks()[0].uri, "opaque:source");
    assert_eq!(a.tracks()[1].id, "track-2");
    assert_eq!(a.chapters().len(), 3);
    assert_eq!(a.chapters()[1].id, "chapter-2");
    assert_eq!(a.chapters()[2].parent, Some(0));
    assert_eq!(a.syncs().len(), 3);
    assert_eq!(a.syncs()[1].part_id, "part-b");

    let p0 = a.locate(0).unwrap();
    assert_eq!((p0.track, p0.offset_ms), (0, 0));
    let p999 = a.locate(999).unwrap();
    assert_eq!((p999.track, p999.offset_ms), (0, 999));
    let p1000 = a.locate(1_000).unwrap();
    assert_eq!((p1000.track, p1000.offset_ms), (1, 0));
    let p3000 = a.locate(3_000).unwrap();
    assert_eq!((p3000.track, p3000.offset_ms), (1, 2_000));
    assert_eq!(a.locate(3_001).unwrap_err().status, Status::Argument);
    assert_eq!(a.time(1, 100).unwrap(), 1_100);
    assert_eq!(a.time(2, 0).unwrap_err().status, Status::Argument);

    assert_eq!(a.sync_at(300, 0, None).unwrap(), Some(0));
    assert_eq!(a.sync_at(300, 1, None).unwrap(), Some(1));
    assert_eq!(a.sync_at(300, 2, None).unwrap(), None);
    assert_eq!(a.sync_at(500, 0, None).unwrap(), Some(1));
    assert_eq!(a.sync_at(3_000, 0, None).unwrap(), None);
    assert_eq!(a.sync_at(0, 4, None).unwrap_err().status, Status::Argument);

    assert_eq!(a.sync_text("part-a", 2, 4, 0, None).unwrap(), Some(0));
    assert_eq!(a.sync_text("part-a", 2, 4, 1, None).unwrap(), Some(2));
    assert_eq!(a.sync_text("part-a", 3, 3, 0, None).unwrap(), Some(2));
    assert_eq!(a.sync_text("part-a", 6, 6, 0, None).unwrap(), None);
    assert_eq!(
        a.sync_text_bytes(&[0xc0], 0, 1, 0, None)
            .unwrap_err()
            .status,
        Status::Encoding
    );

    let stop = AtomicBool::new(true);
    let is_stopped = || stop.load(Ordering::Relaxed);
    let ctrl = Control::with_cancel(&is_stopped);
    assert_eq!(
        a.sync_at(300, 0, Some(&ctrl)).unwrap_err().status,
        Status::Cancelled
    );
    assert_eq!(
        a.sync_text("part-a", 0, 1, 0, Some(&ctrl))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert_eq!(
        Audio::create(&input, Some(&ctrl)).unwrap_err().status,
        Status::Cancelled
    );
    stop.store(false, Ordering::Relaxed);
    let on_progress = |_: Stage, done: u64, _: u64| {
        if done != 0 {
            stop.store(true, Ordering::Relaxed);
        }
    };
    let ctrl_prog = Control {
        cancelled: Some(&is_stopped),
        progress: Some(&on_progress),
    };
    assert_eq!(
        Audio::create(&input, Some(&ctrl_prog)).unwrap_err().status,
        Status::Cancelled
    );

    // Validation rejections
    let mut bad = input.clone();
    bad.tracks[1].id = "first".to_owned();
    assert_eq!(
        Audio::create(&bad, None).unwrap_err().status,
        Status::Argument
    );
    bad = input.clone();
    bad.tracks[0].duration_ms = u64::MAX;
    assert_eq!(
        Audio::create(&bad, None).unwrap_err().status,
        Status::Argument
    );
    bad = input.clone();
    bad.tracks[0].duration_ms = 0;
    assert_eq!(
        Audio::create(&bad, None).unwrap_err().status,
        Status::Argument
    );
    bad = input.clone();
    bad.chapters[2].parent = Some(2);
    assert_eq!(
        Audio::create(&bad, None).unwrap_err().status,
        Status::Argument
    );
    bad = input.clone();
    bad.chapters[2].parent = Some(1);
    assert_eq!(
        Audio::create(&bad, None).unwrap_err().status,
        Status::Argument
    );
    bad = input.clone();
    bad.chapters[2].id = "whole".to_owned();
    assert_eq!(
        Audio::create(&bad, None).unwrap_err().status,
        Status::Argument
    );
    bad = input.clone();
    bad.sync[2].end_ms = 3_001;
    assert_eq!(
        Audio::create(&bad, None).unwrap_err().status,
        Status::Argument
    );
    bad = input.clone();
    bad.sync[2].end = 3;
    assert_eq!(
        Audio::create(&bad, None).unwrap_err().status,
        Status::Argument
    );

    let mut huge = input.clone();
    huge.tracks = vec![AudioTrack::new("t", "u", "m", 1); MAX_AUDIO_TRACKS + 1];
    assert_eq!(
        Audio::create(&huge, None).unwrap_err().status,
        Status::Limit
    );
    huge = input.clone();
    huge.chapters = vec![AudioChapter::new("c", "t", None, 0, 1); MAX_AUDIO_CHAPTERS + 1];
    assert_eq!(
        Audio::create(&huge, None).unwrap_err().status,
        Status::Limit
    );
    huge = input.clone();
    huge.sync = vec![AudioSync::new("p", 0, 1, 0, 1); MAX_AUDIO_SYNCS + 1];
    assert_eq!(
        Audio::create(&huge, None).unwrap_err().status,
        Status::Limit
    );

    let single_max = Audio::create(
        &AudioInput {
            tracks: vec![AudioTrack::new("only", "u", "m", u64::MAX)],
            ..Default::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(single_max.locate(u64::MAX).unwrap().offset_ms, u64::MAX);
}

// ---------------------------------------------------------------------------
// test_audio_player.c
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ProbeState {
    events: Vec<(AudioCommandKind, usize, u64, f64, u64)>,
    releases: usize,
    fail_rate: bool,
    player: Option<Arc<AudioPlayer>>,
}

struct ProbeBackend(Arc<Mutex<ProbeState>>);

impl AudioBackend for ProbeBackend {
    fn command(&mut self, cmd: &AudioCommand<'_>) -> Result<()> {
        assert!(cmd.source.duration_ms > 0 && cmd.rate > 0.0 && cmd.rate <= 16.0);
        let (player, should_fail) = {
            let mut st = self.0.lock().unwrap();
            st.events
                .push((cmd.kind, cmd.track, cmd.offset_ms, cmd.rate, cmd.generation));
            let fail = st.fail_rate && cmd.kind == AudioCommandKind::Rate;
            if fail {
                st.fail_rate = false;
            }
            (st.player.clone(), fail)
        };
        if let Some(p) = player {
            let _ = p.get().expect("get allowed during callback");
            assert_eq!(p.seek(0).unwrap_err().status, Status::Argument);
        }
        if should_fail {
            return Err(Error::io("backend rate failure"));
        }
        Ok(())
    }

    fn release(&mut self) {
        self.0.lock().unwrap().releases += 1;
    }
}

fn make_timeline(inserted: bool) -> Arc<Audio> {
    let mut tracks = vec![
        AudioTrack::new("one", "host:1", "audio/custom", 1_000),
        AudioTrack::new("two", "host:2", "audio/custom", 2_000),
    ];
    if inserted {
        tracks.insert(0, AudioTrack::new("intro", "host:0", "audio/custom", 100));
    }
    Arc::new(
        Audio::create(
            &AudioInput {
                tracks,
                ..Default::default()
            },
            None,
        )
        .unwrap(),
    )
}

#[test]
fn audio_player_control_and_recovery() {
    let state = Arc::new(Mutex::new(ProbeState::default()));
    let player = Arc::new(AudioPlayer::create(
        make_timeline(false),
        Box::new(ProbeBackend(Arc::clone(&state))),
    ));
    state.lock().unwrap().player = Some(Arc::clone(&player));

    assert_eq!(state.lock().unwrap().events, []);
    player.restore("two", 250, 1.5).unwrap();
    assert_eq!(state.lock().unwrap().events, []);
    let snap = player.get().unwrap();
    assert_eq!(snap.time_ms, 1_250);
    assert_eq!(snap.position.track, 1);
    assert_eq!(snap.rate, 1.5);
    assert!(!snap.playing && !snap.needs_reload);

    assert_eq!(
        player.restore("missing", 0, 1.0).unwrap_err().status,
        Status::Argument
    );
    assert_eq!(
        player.restore("two", 2_001, 1.0).unwrap_err().status,
        Status::Argument
    );
    assert_eq!(player.rate(f64::NAN).unwrap_err().status, Status::Argument);
    assert_eq!(player.rate(0.0).unwrap_err().status, Status::Argument);

    player.play().unwrap();
    {
        let st = state.lock().unwrap();
        assert_eq!(st.events.len(), 2);
        assert_eq!(st.events[0].0, AudioCommandKind::Load);
        assert_eq!(st.events[0].1, 1);
        assert_eq!(st.events[0].2, 250);
        assert_eq!(st.events[0].3, 1.5);
        assert_eq!(st.events[1].0, AudioCommandKind::Play);
    }
    let old_gen = player.get().unwrap().generation;
    let count = state.lock().unwrap().events.len();
    player.play().unwrap();
    assert_eq!(state.lock().unwrap().events.len(), count);
    assert_eq!(player.get().unwrap().generation, old_gen);

    player.report(old_gen, 1, 500, false).unwrap();
    assert_eq!(
        player.report(old_gen, 1, 499, false).unwrap_err().status,
        Status::Argument
    );
    player.rate(1.25).unwrap();
    assert_eq!(
        state.lock().unwrap().events.last().unwrap().0,
        AudioCommandKind::Rate
    );
    assert_eq!(
        player.report(old_gen, 1, 600, false).unwrap_err().status,
        Status::Argument
    );
    let snap = player.get().unwrap();
    assert_eq!(snap.position.offset_ms, 500);
    assert_eq!(snap.rate, 1.25);
    assert!(snap.playing);

    player.pause().unwrap();
    assert_eq!(
        state.lock().unwrap().events.last().unwrap().0,
        AudioCommandKind::Pause
    );
    player.seek(1_100).unwrap();
    assert_eq!(
        state.lock().unwrap().events.last().unwrap().0,
        AudioCommandKind::Seek
    );
    let snap = player.get().unwrap();
    assert!(!snap.playing && snap.time_ms == 1_100);

    player.play().unwrap();
    state.lock().unwrap().fail_rate = true;
    let err = player.rate(2.0).unwrap_err();
    assert_eq!(err.status, Status::Io);
    assert_ne!(err.message, "");
    assert_eq!(
        state.lock().unwrap().events.last().unwrap().0,
        AudioCommandKind::Pause
    );
    let snap = player.get().unwrap();
    assert!(!snap.playing && snap.needs_reload && (snap.rate - 1.25).abs() < f64::EPSILON);
    assert_eq!(
        player
            .report(snap.generation, 1, 1_000, false)
            .unwrap_err()
            .status,
        Status::Argument
    );

    player.play().unwrap();
    {
        let st = state.lock().unwrap();
        let n = st.events.len();
        assert_eq!(st.events[n - 2].0, AudioCommandKind::Load);
        assert_eq!(st.events[n - 1].0, AudioCommandKind::Play);
    }
    let cur_gen = player.get().unwrap().generation;
    player.report(cur_gen, 1, 2_000, true).unwrap();
    let snap = player.get().unwrap();
    assert_eq!(snap.time_ms, 3_000);
    assert!(!snap.playing);

    player.play().unwrap();
    {
        let st = state.lock().unwrap();
        assert_eq!(st.events[st.events.len() - 2].1, 0);
    }
    let cur_gen = player.get().unwrap().generation;
    assert_eq!(
        player.report(cur_gen, 0, 999, true).unwrap_err().status,
        Status::Argument
    );
    player.report(cur_gen, 0, 1_000, true).unwrap();
    {
        let st = state.lock().unwrap();
        let n = st.events.len();
        assert_eq!(st.events[n - 2].0, AudioCommandKind::Load);
        assert_eq!(st.events[n - 2].1, 1);
        assert_eq!(st.events[n - 1].0, AudioCommandKind::Play);
    }
    assert_eq!(
        player.report(cur_gen, 0, 1_000, true).unwrap_err().status,
        Status::Argument
    );
    player.seek(3_000).unwrap();
    assert!(!player.get().unwrap().playing);
    assert_eq!(player.seek(3_001).unwrap_err().status, Status::Argument);

    state.lock().unwrap().player = None;
    drop(player);
    let st = state.lock().unwrap();
    assert_eq!(st.releases, 1);
    assert_eq!(st.events.last().unwrap().0, AudioCommandKind::Close);
    drop(st);

    // Resume by ID after inserting an earlier track
    let state2 = Arc::new(Mutex::new(ProbeState::default()));
    let player2 = AudioPlayer::create(
        make_timeline(true),
        Box::new(ProbeBackend(Arc::clone(&state2))),
    );
    player2.restore("two", 500, 2.0).unwrap();
    let snap = player2.get().unwrap();
    assert_eq!((snap.position.track, snap.time_ms), (2, 1_600));
    assert_eq!(state2.lock().unwrap().events, []);
    drop(player2);
    assert_eq!(state2.lock().unwrap().releases, 1);
}

// ---------------------------------------------------------------------------
// test_wave.c
// ---------------------------------------------------------------------------

struct ShortSource {
    data: Vec<u8>,
    virtual_size: u64,
    max_read: usize,
    sparse_head: usize,
    fail: AtomicBool,
    over: AtomicBool,
    reads: Mutex<usize>,
}

impl ShortSource {
    fn from_vec(data: Vec<u8>, max_read: usize) -> Self {
        let len = data.len() as u64;
        Self {
            data,
            virtual_size: len,
            max_read,
            sparse_head: 0,
            fail: AtomicBool::new(false),
            over: AtomicBool::new(false),
            reads: Mutex::new(0),
        }
    }
}

impl ByteSource for ShortSource {
    fn size(&self) -> u64 {
        self.virtual_size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        *self.reads.lock().unwrap() += 1;
        if self.fail.load(Ordering::Relaxed) {
            return Ok(0);
        }
        if self.over.load(Ordering::Relaxed) {
            return Ok(buf.len() + 1);
        }
        if offset >= self.virtual_size {
            return Ok(0);
        }
        let max_n = if self.max_read == 0 {
            buf.len()
        } else {
            buf.len().min(self.max_read)
        };
        let n = max_n.min((self.virtual_size - offset) as usize);
        if self.sparse_head > 0 {
            buf[..n].fill(0);
            if (offset as usize) < self.sparse_head {
                let copy = (self.sparse_head - offset as usize).min(n);
                buf[..copy].copy_from_slice(&self.data[offset as usize..offset as usize + copy]);
            }
            return Ok(n);
        }
        let start = offset as usize;
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        Ok(n)
    }
}

fn build_wav(
    tag: u32,
    bits: u16,
    valid: u16,
    channels: u16,
    pcm: &[u8],
    extensible: bool,
) -> Vec<u8> {
    let fmt_len = if extensible { 40usize } else { 16usize };
    let data_len = pcm.len();
    let pad = data_len & 1;
    let total = 12 + 8 + fmt_len + 8 + data_len + pad;
    let mut b = vec![0u8; total];
    b[0..4].copy_from_slice(b"RIFF");
    b[4..8].copy_from_slice(&((total - 8) as u32).to_le_bytes());
    b[8..12].copy_from_slice(b"WAVE");
    b[12..16].copy_from_slice(b"fmt ");
    b[16..20].copy_from_slice(&(fmt_len as u32).to_le_bytes());
    b[20..22].copy_from_slice(&(if extensible { 65_534u16 } else { tag as u16 }).to_le_bytes());
    b[22..24].copy_from_slice(&channels.to_le_bytes());
    b[24..28].copy_from_slice(&48_000u32.to_le_bytes());
    let align = channels * (bits / 8);
    b[28..32].copy_from_slice(&(48_000u32 * u32::from(align)).to_le_bytes());
    b[32..34].copy_from_slice(&align.to_le_bytes());
    b[34..36].copy_from_slice(&bits.to_le_bytes());
    if extensible {
        let tail: [u8; 12] = [0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];
        b[36..38].copy_from_slice(&22u16.to_le_bytes());
        b[38..40].copy_from_slice(&valid.to_le_bytes());
        b[40..44].copy_from_slice(&(if channels == 2 { 3u32 } else { 0u32 }).to_le_bytes());
        b[44..48].copy_from_slice(&tag.to_le_bytes());
        b[48..60].copy_from_slice(&tail);
    }
    let data_off = 20 + fmt_len;
    b[data_off..data_off + 4].copy_from_slice(b"data");
    b[data_off + 4..data_off + 8].copy_from_slice(&(data_len as u32).to_le_bytes());
    b[data_off + 8..data_off + 8 + data_len].copy_from_slice(pcm);
    b
}

#[test]
fn wave_decoding_formats_errors_and_sparse() {
    let u8_pcm = [0u8, 128, 255];
    let src = Arc::new(ShortSource::from_vec(
        build_wav(1, 8, 8, 1, &u8_pcm, false),
        3,
    ));
    let mut w = WaveReader::open_source(src.clone(), None).unwrap();
    assert_eq!(w.format().frames, 3);
    assert_eq!(w.format().channels, 1);
    assert_eq!(w.format().sample_rate, 48_000);
    assert!(!w.format().floating);
    let mut out = [99.0_f32; 16];
    assert_eq!(w.read(0, 5, &mut out, None).unwrap(), 3);
    near(out[0], -1.0);
    near(out[1], 0.0);
    near(out[2], 127.0 / 128.0);
    assert_eq!((out[3], out[4]), (0.0, 0.0));

    let stop = true;
    let cancel_cb = || stop;
    let ctrl = Control::with_cancel(&cancel_cb);
    out[0] = 1.0;
    assert_eq!(
        w.read(0, 3, &mut out, Some(&ctrl)).unwrap_err().status,
        Status::Cancelled
    );
    assert_eq!(out[0], 0.0);

    src.fail.store(true, Ordering::Relaxed);
    out[0] = 1.0;
    assert_eq!(w.read(0, 3, &mut out, None).unwrap_err().status, Status::Io);
    assert_eq!(out[0], 0.0);
    src.fail.store(false, Ordering::Relaxed);

    src.over.store(true, Ordering::Relaxed);
    assert_eq!(w.read(0, 3, &mut out, None).unwrap_err().status, Status::Io);
    src.over.store(false, Ordering::Relaxed);

    assert_eq!(w.read(3, 1, &mut out, None).unwrap(), 0);
    assert_eq!(
        w.read(4, 1, &mut out, None).unwrap_err().status,
        Status::Argument
    );
    assert_eq!(
        w.read(0, 65_537, &mut vec![0.0; 65_537], None)
            .unwrap_err()
            .status,
        Status::Limit
    );

    // 16-bit stereo
    let stereo = [0u8, 128, 255, 127, 0, 0, 0, 192];
    let mut w = WaveReader::open_source(
        Arc::new(MemorySource::from_vec(build_wav(
            1, 16, 16, 2, &stereo, false,
        ))),
        None,
    )
    .unwrap();
    assert_eq!(w.read(0, 2, &mut out, None).unwrap(), 2);
    near(out[0], -1.0);
    near(out[1], 32_767.0 / 32_768.0);
    near(out[2], 0.0);
    near(out[3], -0.5);

    // 24-bit mono and 20-in-24 extensible
    let s24 = [0u8, 0, 128, 0, 0, 0, 255, 255, 127];
    let mut w = WaveReader::open_source(
        Arc::new(MemorySource::from_vec(build_wav(1, 24, 24, 1, &s24, false))),
        None,
    )
    .unwrap();
    w.read(0, 3, &mut out, None).unwrap();
    near(out[0], -1.0);
    near(out[1], 0.0);
    near(out[2], 8_388_607.0 / 8_388_608.0);

    let s20 = [0u8, 0, 128, 240, 255, 127];
    let mut w = WaveReader::open_source(
        Arc::new(MemorySource::from_vec(build_wav(1, 24, 20, 1, &s20, true))),
        None,
    )
    .unwrap();
    assert_eq!(w.format().valid_bits, 20);
    w.read(0, 2, &mut out, None).unwrap();
    near(out[0], -1.0);
    near(out[1], 524_287.0 / 524_288.0);

    // 32-bit PCM
    let s32 = [0u8, 0, 0, 128, 255, 255, 255, 127];
    let mut w = WaveReader::open_source(
        Arc::new(MemorySource::from_vec(build_wav(1, 32, 32, 1, &s32, false))),
        None,
    )
    .unwrap();
    w.read(0, 2, &mut out, None).unwrap();
    near(out[0], -1.0);
    near(out[1], 1.0);

    // 32-bit float + clamping + NaN rejection
    let f32s = [0u8, 0, 0, 192, 0, 0, 0, 63, 0, 0, 0, 64, 0, 0, 192, 127];
    let mut w = WaveReader::open_source(
        Arc::new(MemorySource::from_vec(build_wav(
            3, 32, 32, 1, &f32s, false,
        ))),
        None,
    )
    .unwrap();
    w.read(0, 3, &mut out, None).unwrap();
    near(out[0], -1.0);
    near(out[1], 0.5);
    near(out[2], 1.0);
    assert_eq!(
        w.read(2, 2, &mut out, None).unwrap_err().status,
        Status::Format
    );
    assert_eq!((out[0], out[1]), (0.0, 0.0));

    // 64-bit float extensible
    let f64s = [0u8, 0, 0, 0, 0, 0, 240, 191, 0, 0, 0, 0, 0, 0, 224, 63];
    let mut w = WaveReader::open_source(
        Arc::new(MemorySource::from_vec(build_wav(3, 64, 64, 1, &f64s, true))),
        None,
    )
    .unwrap();
    w.read(0, 2, &mut out, None).unwrap();
    near(out[0], -1.0);
    near(out[1], 0.5);

    // Invalid mask, bad GUID, chunk ordering, duplicate fmt, odd JUNK chunk
    let mut bad_mask = build_wav(1, 16, 16, 2, &stereo, true);
    bad_mask[40] = 1;
    assert_eq!(
        WaveReader::open_source(Arc::new(MemorySource::from_vec(bad_mask)), None)
            .err()
            .unwrap()
            .status,
        Status::Format
    );
    let mut bad_guid = build_wav(1, 16, 16, 2, &stereo, true);
    bad_guid[59] ^= 1;
    assert_eq!(
        WaveReader::open_source(Arc::new(MemorySource::from_vec(bad_guid)), None)
            .err()
            .unwrap()
            .status,
        Status::Format
    );
    let mut with_junk = build_wav(1, 8, 8, 1, &u8_pcm, false);
    with_junk.splice(12..12, b"JUNK\x01\x00\x00\x00\x07\x00".iter().copied());
    let new_sz = (with_junk.len() - 8) as u32;
    with_junk[4..8].copy_from_slice(&new_sz.to_le_bytes());
    let mut w = WaveReader::open_source(Arc::new(MemorySource::from_vec(with_junk)), None).unwrap();
    w.read(0, 1, &mut out, None).unwrap();
    near(out[0], -1.0);

    // data before fmt
    let mut swapped = build_wav(1, 8, 8, 1, &u8_pcm, false);
    let fmt = swapped[12..36].to_vec();
    let data = swapped[36..48].to_vec();
    swapped[12..24].copy_from_slice(&data);
    swapped[24..48].copy_from_slice(&fmt);
    let mut w = WaveReader::open_source(Arc::new(MemorySource::from_vec(swapped)), None).unwrap();
    w.read(2, 1, &mut out, None).unwrap();
    near(out[0], 127.0 / 128.0);

    // Duplicate fmt
    let mut dup_fmt = build_wav(1, 8, 8, 1, &u8_pcm, false);
    let fmt_chunk = dup_fmt[12..36].to_vec();
    dup_fmt.extend_from_slice(&fmt_chunk);
    let new_sz = (dup_fmt.len() - 8) as u32;
    dup_fmt[4..8].copy_from_slice(&new_sz.to_le_bytes());
    assert_eq!(
        WaveReader::open_source(Arc::new(MemorySource::from_vec(dup_fmt)), None)
            .err()
            .unwrap()
            .status,
        Status::Format
    );

    // Sparse >4 GiB RIFF
    let mut hdr = build_wav(1, 8, 8, 1, &[], false);
    hdr[4..8].copy_from_slice(&(u32::MAX - 1).to_le_bytes());
    hdr[40..44].copy_from_slice(&(u32::MAX - 37).to_le_bytes());
    let sparse = Arc::new(ShortSource {
        data: hdr,
        virtual_size: u64::from(u32::MAX) + 7,
        max_read: 3,
        sparse_head: 44,
        fail: AtomicBool::new(false),
        over: AtomicBool::new(false),
        reads: Mutex::new(0),
    });
    let mut w = WaveReader::open_source(sparse.clone(), None).unwrap();
    assert_eq!(w.format().frames, u64::from(u32::MAX - 37));
    assert!(*sparse.reads.lock().unwrap() < 32);
    assert_eq!(
        w.read(u64::from(u32::MAX - 38), 1, &mut out, None).unwrap(),
        1
    );
    assert_eq!(out[0], -1.0);

    // Disk file
    let path = temp_file("wave_test.wav");
    std::fs::write(&path, build_wav(1, 8, 8, 1, &u8_pcm, false)).unwrap();
    let mut w = WaveReader::open(&path, None).unwrap();
    w.read(2, 1, &mut out, None).unwrap();
    near(out[0], 127.0 / 128.0);
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------
// test_flac.c
// ---------------------------------------------------------------------------

struct BitWriter {
    bytes: Vec<u8>,
    left: u8,
}

impl BitWriter {
    fn new(bytes: Vec<u8>) -> Self {
        Self { bytes, left: 0 }
    }
    fn put_bits(&mut self, count: u32, value: u64) {
        for i in (0..count).rev() {
            if self.left == 0 {
                self.bytes.push(0);
                self.left = 8;
            }
            self.left -= 1;
            let last = self.bytes.len() - 1;
            self.bytes[last] |= (((value >> i) & 1) as u8) << self.left;
        }
    }
    fn put_coded(&mut self, value: u64) {
        if value < 128 {
            self.put_bits(8, value);
            return;
        }
        let mut n = 2u32;
        while n < 7 && value >= (1u64 << (5 * n + 1)) {
            n += 1;
        }
        let lead = ((0xffu32 << (8 - n)) & 0xff) | ((value >> (6 * (n - 1))) as u32);
        self.put_bits(8, u64::from(lead));
        for i in (0..n - 1).rev() {
            self.put_bits(8, 0x80 | ((value >> (6 * i)) & 0x3f));
        }
    }
}

fn crc(data: &[u8], width: u32, poly: u32) -> u32 {
    let mut val = 0u32;
    let mask = (1u32 << width) - 1;
    let top = 1u32 << (width - 1);
    for &b in data {
        val ^= u32::from(b) << (width - 8);
        for _ in 0..8 {
            val = ((val << 1) ^ if (val & top) != 0 { poly } else { 0 }) & mask;
        }
    }
    val
}

fn flac_stream(channels: u32, width: u32, samples: u64, block: u16, seek: bool) -> Vec<u8> {
    let mut out = vec![0u8; if seek { 82 } else { 42 }];
    out[0..4].copy_from_slice(b"fLaC");
    out[4] = if seek { 0 } else { 128 };
    out[7] = 34;
    out[8..10].copy_from_slice(&block.to_be_bytes());
    out[10..12].copy_from_slice(&block.to_be_bytes());
    let packed = (48_000u64 << 44)
        | (u64::from(channels - 1) << 41)
        | (u64::from(width - 1) << 36)
        | samples;
    out[18..26].copy_from_slice(&packed.to_be_bytes());
    if seek {
        out[42] = 131;
        out[45] = 36;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn append_flac_frame(
    buf: &mut Vec<u8>,
    channels: usize,
    width: u32,
    count: usize,
    assignment: u32,
    number: u64,
    variable: bool,
    data: &[[i64; 64]; 8],
    sub_type: u32,
    wasted: u32,
    method: u32,
    parameter: i32,
    shift: i32,
) -> usize {
    let start = buf.len();
    let mut w = BitWriter::new(std::mem::take(buf));
    w.put_bits(16, if variable { 0xfff9 } else { 0xfff8 });
    w.put_bits(8, 0x60);
    w.put_bits(8, u64::from(assignment << 4));
    w.put_coded(number);
    w.put_bits(8, (count - 1) as u64);
    let c8 = crc(&w.bytes[start..], 8, 7);
    w.put_bits(8, u64::from(c8));

    for c in 0..channels {
        let mut transformed = [0i64; 64];
        for i in 0..count {
            transformed[i] = match assignment {
                8 if c == 1 => data[0][i] - data[1][i],
                9 if c == 0 => data[0][i] - data[1][i],
                10 => {
                    if c == 1 {
                        data[0][i] - data[1][i]
                    } else {
                        let sum = data[0][i] + data[1][i];
                        sum / 2 - i64::from(sum < 0 && sum % 2 != 0)
                    }
                }
                _ => data[c][i],
            };
        }
        let mut bits = width;
        if (assignment == 8 && c == 1)
            || (assignment == 9 && c == 0)
            || (assignment == 10 && c == 1)
        {
            bits += 1;
        }
        let order = if sub_type >= 32 {
            (sub_type - 31) as usize
        } else if sub_type >= 8 {
            (sub_type - 8) as usize
        } else {
            0
        };
        w.put_bits(8, u64::from((sub_type << 1) | u32::from(wasted != 0)));
        for i in 0..wasted {
            w.put_bits(1, u64::from(i + 1 == wasted));
        }
        bits -= wasted;
        let divisor = 1i64 << wasted;
        if sub_type < 2 {
            let n = if sub_type == 1 { count } else { 1 };
            for &val in &transformed[..n] {
                w.put_bits(bits, (val / divisor) as u64);
            }
        } else {
            for &val in &transformed[..order] {
                w.put_bits(bits, (val / divisor) as u64);
            }
            let mut coeff = [0i64; 32];
            if sub_type >= 32 {
                w.put_bits(4, 3);
                w.put_bits(5, shift as u64);
                for (i, slot) in coeff[..order].iter_mut().enumerate() {
                    *slot = if i == 0 {
                        2
                    } else if i == 1 {
                        -1
                    } else {
                        0
                    };
                    w.put_bits(4, *slot as u64);
                }
            } else {
                const FIXED: [[i64; 4]; 5] = [
                    [0, 0, 0, 0],
                    [1, 0, 0, 0],
                    [2, -1, 0, 0],
                    [3, -3, 1, 0],
                    [4, -6, 4, -1],
                ];
                coeff[..order].copy_from_slice(&FIXED[order][..order]);
            }
            w.put_bits(2, u64::from(method));
            w.put_bits(4, 0);
            w.put_bits(
                if method != 0 { 5 } else { 4 },
                if parameter < 0 {
                    if method != 0 { 31 } else { 15 }
                } else {
                    parameter as u64
                },
            );
            if parameter < 0 {
                w.put_bits(5, (-parameter) as u64);
            }
            for i in order..count {
                let mut pred = 0i64;
                for k in 0..order {
                    pred += coeff[k] * (transformed[i - k - 1] / divisor);
                }
                if shift > 0 {
                    let d = 1i64 << shift;
                    pred = pred / d - i64::from(pred < 0 && pred % d != 0);
                } else if shift < 0 {
                    pred *= 1i64 << (-shift);
                }
                let res = transformed[i] / divisor - pred;
                if parameter < 0 {
                    w.put_bits((-parameter) as u32, res as u64);
                } else {
                    let folded = if res < 0 {
                        ((-res) as u64) * 2 - 1
                    } else {
                        (res as u64) * 2
                    };
                    let q = folded >> parameter;
                    for _ in 0..q {
                        w.put_bits(1, 0);
                    }
                    w.put_bits(1, 1);
                    w.put_bits(parameter as u32, folded);
                }
            }
        }
    }
    w.left = 0;
    let c16 = crc(&w.bytes[start..], 16, 0x8005);
    w.put_bits(16, u64::from(c16));
    *buf = w.bytes;
    start
}

fn verify_flac(buf: Vec<u8>, channels: usize, width: u32, count: usize, data: &[[i64; 64]; 8]) {
    let mut f = FlacReader::open_source(Arc::new(MemorySource::from_vec(buf)), None).unwrap();
    assert_eq!(f.format().frames, count as u64);
    assert_eq!(f.format().channels, channels as u32);
    assert_eq!(f.format().bits_per_sample, width);
    assert_eq!(f.format().sample_rate, 48_000);
    let mut out = vec![0.0_f32; (count + 3) * channels];
    assert_eq!(f.read(0, count, &mut out, None).unwrap(), count);
    let scale = 2.0_f64.powi(1 - width.cast_signed());
    for i in 0..count {
        for c in 0..channels {
            near(out[i * channels + c], data[c][i] as f64 * scale);
        }
    }
    assert_eq!(f.read((count - 1) as u64, 3, &mut out, None).unwrap(), 1);
    assert!(out[channels..3 * channels].iter().all(|&x| x == 0.0));
}

#[test]
fn flac_subframes_stereo_seek_crc_and_unknown_length() {
    let mut data = [[0i64; 64]; 8];
    for (c, row) in data.iter_mut().enumerate() {
        for (i, slot) in row.iter_mut().take(32).enumerate() {
            *slot = i64::try_from(i).unwrap() * 4 + i64::try_from(c).unwrap() * 10 - 80;
        }
    }

    for kind in 0..10u32 {
        let actual = match kind {
            0 => 0,
            1 => 1,
            2..=6 => kind + 6,
            7 => 32,
            8 => 33,
            _ => 35,
        };
        if actual == 0 {
            data[0][..32].fill(-12);
        } else {
            for (i, slot) in data[0].iter_mut().take(32).enumerate() {
                *slot = i64::try_from(i).unwrap() * 4 - 80;
            }
        }
        let mut buf = flac_stream(1, 16, 32, 32, false);
        append_flac_frame(
            &mut buf,
            1,
            16,
            32,
            0,
            0,
            false,
            &data,
            actual,
            if actual == 1 { 2 } else { 0 },
            kind & 1,
            if kind == 8 { -16 } else { 3 },
            i32::from(kind == 9),
        );
        verify_flac(buf, 1, 16, 32, &data);
    }

    // Negative LPC shift and reserved subframe rejected
    for (sub_type, shift) in [(33, -1), (63, 0)] {
        let mut buf = flac_stream(1, 16, 32, 32, false);
        append_flac_frame(
            &mut buf, 1, 16, 32, 0, 0, false, &data, sub_type, 0, 0, 3, shift,
        );
        let mut f = FlacReader::open_source(Arc::new(MemorySource::from_vec(buf)), None).unwrap();
        let mut out = [0.0_f32; 32];
        assert_eq!(
            f.read(0, 32, &mut out, None).unwrap_err().status,
            Status::Format
        );
    }

    // Left/right/mid-side stereo at 16-bit and 32-bit
    for assignment in 8..=10u32 {
        let (left, right_all) = data.split_at_mut(1);
        for (i, (l, r)) in left[0]
            .iter_mut()
            .zip(right_all[0].iter_mut())
            .take(32)
            .enumerate()
        {
            let iv = i64::try_from(i).unwrap();
            *l = iv * 17 - 230;
            *r = 200 - iv * 11;
        }
        let mut buf = flac_stream(2, 16, 32, 32, false);
        append_flac_frame(
            &mut buf, 2, 16, 32, assignment, 0, false, &data, 1, 0, 0, 0, 0,
        );
        verify_flac(buf, 2, 16, 32, &data);

        let (left, right_all) = data.split_at_mut(1);
        for (i, (l, r)) in left[0]
            .iter_mut()
            .zip(right_all[0].iter_mut())
            .take(32)
            .enumerate()
        {
            *l = if (i & 1) != 0 {
                i64::from(i32::MAX)
            } else {
                i64::from(i32::MIN)
            };
            *r = if (i & 1) != 0 {
                i64::from(i32::MIN)
            } else {
                i64::from(i32::MAX)
            };
        }
        let mut buf = flac_stream(2, 32, 32, 32, false);
        append_flac_frame(
            &mut buf, 2, 32, 32, assignment, 0, false, &data, 1, 0, 0, 0, 0,
        );
        verify_flac(buf, 2, 32, 32, &data);
    }

    // 1..=8 channels, 4-bit
    for c in 1..=8usize {
        for row in data.iter_mut().take(c) {
            for (i, slot) in row.iter_mut().take(32).enumerate() {
                *slot = i64::try_from(i % 8).unwrap() - 4;
            }
        }
        let mut buf = flac_stream(c as u32, 4, 32, 32, false);
        append_flac_frame(
            &mut buf,
            c,
            4,
            32,
            (c - 1) as u32,
            0,
            false,
            &data,
            1,
            0,
            0,
            0,
            0,
        );
        verify_flac(buf, c, 4, 32, &data);
    }

    // Variable block + SEEKTABLE + bad seek point
    let mut buf = flac_stream(1, 16, 173, 32, true);
    let audio_start = buf.len();
    for i in 0..5u64 {
        append_flac_frame(&mut buf, 1, 16, 32, 0, i * 32, true, &data, 1, 0, 0, 0, 0);
    }
    let second = buf.len();
    append_flac_frame(&mut buf, 1, 16, 13, 0, 160, true, &data, 1, 0, 0, 0, 0);
    buf[46..54].copy_from_slice(&0u64.to_be_bytes());
    buf[54..62].copy_from_slice(&0u64.to_be_bytes());
    buf[62..64].copy_from_slice(&32u16.to_be_bytes());
    buf[64..72].copy_from_slice(&160u64.to_be_bytes());
    buf[72..80].copy_from_slice(&((second - audio_start) as u64).to_be_bytes());
    buf[80..82].copy_from_slice(&13u16.to_be_bytes());
    let src = Arc::new(ShortSource::from_vec(buf.clone(), 0));
    let mut f = FlacReader::open_source(src.clone(), None).unwrap();
    *src.reads.lock().unwrap() = 0;
    let mut out = [0.0_f32; 64];
    assert_eq!(f.read(165, 4, &mut out, None).unwrap(), 4);
    assert!(*src.reads.lock().unwrap() <= 2);
    near(out[0], data[0][5] as f64 * 2.0_f64.powi(-15));
    assert_eq!(f.read(31, 3, &mut out, None).unwrap(), 3);
    near(out[0], data[0][31] as f64 * 2.0_f64.powi(-15));
    near(out[1], data[0][0] as f64 * 2.0_f64.powi(-15));

    let mut bad_seek = buf.clone();
    bad_seek[72..80].copy_from_slice(&((second - audio_start + 1) as u64).to_be_bytes());
    let mut f = FlacReader::open_source(Arc::new(MemorySource::from_vec(bad_seek)), None).unwrap();
    assert_eq!(
        f.read(165, 1, &mut out, None).unwrap_err().status,
        Status::Format
    );

    // Unknown length resolved via FlacReader and PcmReader
    let mut unk = flac_stream(1, 16, 0, 32, false);
    append_flac_frame(&mut unk, 1, 16, 32, 0, 0, false, &data, 1, 0, 0, 0, 0);
    append_flac_frame(&mut unk, 1, 16, 13, 0, 1, false, &data, 1, 0, 0, 0, 0);
    let mut f =
        FlacReader::open_source(Arc::new(MemorySource::from_vec(unk.clone())), None).unwrap();
    let mut p = PcmReader::open_source(Arc::new(MemorySource::from_vec(unk)), None).unwrap();
    assert_eq!(f.format().frames, UNKNOWN_FRAMES);
    assert_eq!(p.format().frames, UNKNOWN_FRAMES);
    let mut out2 = [0.0_f32; 20];
    assert_eq!(f.read(40, 20, &mut out, None).unwrap(), 5);
    assert_eq!(p.read(40, 20, &mut out2, None).unwrap(), 5);
    assert_eq!(f.format().frames, 45);
    assert_eq!(p.format().frames, 45);
    assert_eq!(&out[..20], &out2[..20]);

    // CRC header / footer failure clears output + disk open
    let mut single = flac_stream(1, 16, 32, 32, false);
    let frame_start = append_flac_frame(&mut single, 1, 16, 32, 0, 0, false, &data, 1, 0, 0, 0, 0);
    let mut bad_crc8 = single.clone();
    bad_crc8[frame_start + 6] ^= 1;
    let mut f = FlacReader::open_source(Arc::new(MemorySource::from_vec(bad_crc8)), None).unwrap();
    assert_eq!(
        f.read(0, 32, &mut out, None).unwrap_err().status,
        Status::Format
    );
    assert!(out[..32].iter().all(|&x| x == 0.0));
    let mut bad_crc16 = single.clone();
    *bad_crc16.last_mut().unwrap() ^= 1;
    let mut f = FlacReader::open_source(Arc::new(MemorySource::from_vec(bad_crc16)), None).unwrap();
    assert_eq!(
        f.read(0, 32, &mut out, None).unwrap_err().status,
        Status::Format
    );
    assert!(out[..32].iter().all(|&x| x == 0.0));

    let path = temp_file("flac_test.flac");
    std::fs::write(&path, &single).unwrap();
    let mut f = FlacReader::open(&path, None).unwrap();
    assert_eq!(f.read(17, 3, &mut out, None).unwrap(), 3);
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------
// test_pcm.c
// ---------------------------------------------------------------------------

struct CustomProvider {
    mode: u32,
}

impl PcmProvider for CustomProvider {
    fn read(
        &mut self,
        first_frame: u64,
        frames: usize,
        output: &mut [f32],
        _control: Option<&Control<'_>>,
    ) -> Result<usize> {
        let mut n = if first_frame < 4 {
            (4 - first_frame) as usize
        } else {
            0
        };
        if n > frames {
            n = frames;
        }
        for slot in &mut output[..n * 2] {
            *slot = (first_frame + 1) as f32 / 10.0;
        }
        match self.mode {
            1 => {
                output[0] = f32::NAN;
                Ok(n)
            }
            2 => Ok(frames + 1),
            3 => Err(Error::io("host decoder unavailable")),
            4 => Ok(n.saturating_sub(1)),
            _ => Ok(n),
        }
    }
}

#[test]
fn pcm_provider_contracts_and_fixture_wav() {
    let mut pcm = PcmReader::create(
        PcmInfo {
            sample_rate: 48_000,
            channels: 2,
            channel_mask: 3,
            frames: 4,
        },
        Box::new(CustomProvider { mode: 0 }),
    )
    .unwrap();
    let mut out = [0.0_f32; 16];
    assert_eq!(pcm.read(0, 4, &mut out, None).unwrap(), 4);
    assert_eq!(out[0], 0.1);
    assert_eq!(out[7], 0.1);
    out.fill(1.0);
    assert_eq!(pcm.read(3, 8, &mut out, None).unwrap(), 1);
    assert_eq!(out[0], 0.4);
    assert!(out[2..].iter().all(|&x| x == 0.0));
    assert_eq!(pcm.read(4, 8, &mut out, None).unwrap(), 0);
    assert_eq!(
        pcm.read(5, 1, &mut out, None).unwrap_err().status,
        Status::Argument
    );
    assert_eq!(
        pcm.read(0, 65_537, &mut vec![0.0; 65_537 * 2], None)
            .unwrap_err()
            .status,
        Status::Limit
    );

    for (mode, expected) in [
        (1u32, Status::Format),
        (2, Status::Format),
        (3, Status::Io),
        (4, Status::Format),
    ] {
        let mut p = PcmReader::create(
            PcmInfo {
                sample_rate: 48_000,
                channels: 2,
                channel_mask: 3,
                frames: 4,
            },
            Box::new(CustomProvider { mode }),
        )
        .unwrap();
        out.fill(1.0);
        assert_eq!(p.read(0, 4, &mut out, None).unwrap_err().status, expected);
        assert!(out[..8].iter().all(|&x| x == 0.0));
    }

    assert!(
        PcmReader::create(
            PcmInfo {
                sample_rate: 48_000,
                channels: 33,
                channel_mask: 0,
                frames: 4
            },
            Box::new(CustomProvider { mode: 0 })
        )
        .is_err()
    );
    assert!(
        PcmReader::create(
            PcmInfo {
                sample_rate: 48_000,
                channels: 2,
                channel_mask: 1,
                frames: 4
            },
            Box::new(CustomProvider { mode: 0 })
        )
        .is_err()
    );

    // Original pcm.wav fixture
    let wav_path = repo_fixtures().join("audio").join("pcm.wav");
    let bytes = std::fs::read(&wav_path).unwrap();
    let src = Arc::new(ShortSource::from_vec(bytes, 3));
    let mut pcm = PcmReader::open_source(src, None).unwrap();
    assert_eq!(pcm.format().channels, 1);
    assert_eq!(pcm.format().frames, 3_200);
    let mut actual = [0.0_f32; 128];
    let mut expected = [0.0_f32; 128];
    assert_eq!(pcm.read(0, 128, &mut actual, None).unwrap(), 128);
    let mut wave = WaveReader::open(&wav_path, None).unwrap();
    assert_eq!(wave.read(0, 128, &mut expected, None).unwrap(), 128);
    assert_eq!(actual, expected);

    let unknown = Arc::new(MemorySource::copy_from_slice(b"no codec"));
    assert_eq!(
        PcmReader::open_source(unknown, None).err().unwrap().status,
        Status::Format
    );
}

// ---------------------------------------------------------------------------
// test_stretch.c
// ---------------------------------------------------------------------------

fn run_stretch(
    input: &[f32],
    frames: usize,
    sample_rate: u32,
    channels: u32,
    speed: f64,
    split: u32,
    pull_size: usize,
) -> Vec<f32> {
    let ch = channels as usize;
    let mut s = Stretch::create(sample_rate, channels, speed).unwrap();
    let state = s.get();
    let expected = ((frames as f64) / state.rate + 0.5).floor() as usize;
    let mut out = Vec::with_capacity(expected * ch);
    let mut pull_buf = vec![0.0_f32; pull_size * ch];
    let mut rng = 14_517u32;
    let mut at = 0usize;
    let mut iterations = 0usize;

    while at < frames {
        let step = match split {
            1 => 1,
            2 => 137,
            3 => {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (rng % 2_048 + 1) as usize
            }
            _ => 65_536,
        }
        .min(frames - at);
        let accepted = s.push(&input[at * ch..], step, None).unwrap();
        at += accepted;
        let mut pulled = 0usize;
        loop {
            let got = s.pull(&mut pull_buf, pull_size, None).unwrap();
            if got == 0 {
                break;
            }
            out.extend_from_slice(&pull_buf[..got * ch]);
            pulled += got;
        }
        assert!(accepted > 0 || pulled > 0);
        iterations += 1;
        assert!(iterations <= frames + 1_000);
    }
    s.finish().unwrap();
    s.finish().unwrap();
    loop {
        let got = s.pull(&mut pull_buf, pull_size, None).unwrap();
        if got == 0 {
            break;
        }
        out.extend_from_slice(&pull_buf[..got * ch]);
    }
    assert_eq!(out.len() / ch, expected);
    let end = s.get();
    assert!(end.finished && end.drained && end.input_frames == frames as u64);
    assert_eq!(end.output_frames, expected as u64);
    assert_eq!(end.output_buffered, 0);
    out
}

fn measure_hz(data: &[f32], channels: usize, sample_rate: u32) -> f64 {
    let count = data.len() / channels;
    let begin = sample_rate as usize / 10;
    let end = count - sample_rate as usize / 10;
    let mut first = 0.0;
    let mut last = 0.0;
    let mut crossings = 0u32;
    for i in (begin + 1)..end {
        let a = f64::from(data[(i - 1) * channels]);
        let b = f64::from(data[i * channels]);
        if a <= 0.0 && b > 0.0 {
            let t = (i - 1) as f64 + a / (a - b);
            if crossings == 0 {
                first = t;
            }
            last = t;
            crossings += 1;
        }
    }
    assert!(crossings > 20);
    f64::from(crossings - 1) * f64::from(sample_rate) / (last - first)
}

#[test]
fn wsola_stretch_pitch_determinism_and_limits() {
    let sr = 48_000u32;
    let ch = 2u32;
    let frames = 96_017usize;
    let mut input = vec![0.0_f32; frames * 2];
    for i in 0..frames {
        let v =
            (0.5 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / f64::from(sr)).sin()) as f32;
        input[i * 2] = v;
        input[i * 2 + 1] = -v;
    }

    for &speed in &[0.5, 0.75, 1.0, 1.5, 2.0] {
        let base = run_stretch(&input, frames, sr, ch, speed, 0, 4_096);
        let hz = measure_hz(&base, 2, sr);
        assert!((hz - 440.0).abs() < 4.4, "speed={speed} hz={hz}");
        if (speed - 1.0).abs() < f64::EPSILON {
            assert_eq!(base, input);
        }
        let split = run_stretch(&input, frames, sr, ch, speed, 2, 1);
        assert_eq!(split, base);
    }

    // Non-dyadic rate
    for i in 0..frames {
        let v =
            (0.5 * (2.0 * std::f64::consts::PI * 220.0 * i as f64 / f64::from(sr)).sin()) as f32;
        input[i * 2] = v;
        input[i * 2 + 1] = -v;
    }
    let a = run_stretch(&input, frames, sr, ch, 1.333_333_333, 0, 4_096);
    let b = run_stretch(&input, frames, sr, ch, 1.333_333_333, 3, 97);
    assert_eq!(a, b);
    assert!((measure_hz(&a, 2, sr) - 220.0).abs() < 2.2);

    // Invalid bounds & reset
    assert!(Stretch::create(7_349, 2, 1.0).is_err());
    assert!(Stretch::create(192_001, 2, 1.0).is_err());
    assert!(Stretch::create(48_000, 0, 1.0).is_err());
    assert!(Stretch::create(48_000, 9, 1.0).is_err());
    assert!(Stretch::create(48_000, 2, 0.49).is_err());
    assert!(Stretch::create(48_000, 2, 2.01).is_err());
    assert!(Stretch::create(48_000, 2, f64::INFINITY).is_err());

    let mut s = Stretch::create(48_000, 2, 1.25).unwrap();
    assert_eq!(
        s.push(&[0.0, f32::NAN], 1, None).unwrap_err().status,
        Status::Argument
    );
    s.reset(1.0).unwrap();
    let st = s.get();
    assert_eq!(
        (st.input_frames, st.output_frames, st.latency_frames),
        (0, 0, 0)
    );
    s.finish().unwrap();
    assert_eq!(
        s.push(&[0.0, 0.0], 1, None).unwrap_err().status,
        Status::Argument
    );
}

// ---------------------------------------------------------------------------
// test_audio_output.c (deterministic sinks only — never touches hardware)
// ---------------------------------------------------------------------------

#[test]
fn audio_output_validation_and_deterministic_sinks() {
    let compiled = audio_output_backend();
    assert_eq!(compiled.is_some(), cfg!(feature = "native-output"));

    for bad_rate in [0u32, 1, 7_999, 192_001, u32::MAX] {
        assert_eq!(
            AudioOutput::from_backend(bad_rate, 2, Box::new(SilentOutput::new(4)))
                .err()
                .unwrap()
                .status,
            Status::Argument
        );
    }
    for bad_ch in [0u32, 3, u32::MAX] {
        assert_eq!(
            AudioOutput::from_backend(48_000, bad_ch, Box::new(SilentOutput::new(4)))
                .err()
                .unwrap()
                .status,
            Status::Argument
        );
    }

    let (mem, state) = MemoryOutput::new(4);
    let mut out = AudioOutput::from_backend(48_000, 2, Box::new(mem)).unwrap();
    assert_eq!(out.backend_name(), "memory");
    assert_eq!(out.pending().unwrap(), 0);
    out.pause(true).unwrap();
    assert_eq!(
        out.write(&[f32::NAN, 0.0], 1).unwrap_err().error.status,
        Status::Argument
    );
    assert_eq!(
        out.write(&[f32::INFINITY, 0.0], 1)
            .unwrap_err()
            .error
            .status,
        Status::Argument
    );
    assert_eq!(
        out.write(&vec![0.0; 65_537 * 2], 65_537)
            .unwrap_err()
            .error
            .status,
        Status::Limit
    );
    assert_eq!(out.write(&[0.5, -0.5], 1).unwrap(), 0);
    out.pause(false).unwrap();
    let written = out
        .write(&[-2.0, 2.0, -0.5, 0.5, 0.0, 0.0, 1.0, -1.0, 0.2, 0.2], 5)
        .unwrap();
    assert_eq!(written, 4);
    assert_eq!(out.pending().unwrap(), 4);
    {
        let st = state.lock().unwrap();
        assert_eq!(st.queued[0], i16::MIN);
        assert_eq!(st.queued[1], i16::MAX);
        assert_eq!(st.total_frames_written, 4);
    }
    out.flush().unwrap();
    assert_eq!(out.pending().unwrap(), 0);

    // Partial write honored on injected I/O error
    state.lock().unwrap().fail_after_frames = Some(2);
    let err = out.write(&[0.1; 8], 4).unwrap_err();
    assert_eq!(err.error.status, Status::Io);
    assert_eq!(err.written, 2);
    assert_eq!(out.pending().unwrap(), 2);

    // Silent sink backpressure
    let mut silent = AudioOutput::from_backend(44_100, 1, Box::new(SilentOutput::new(3))).unwrap();
    assert_eq!(silent.write(&[0.0; 5], 5).unwrap(), 3);
    assert_eq!(silent.write(&[0.0; 2], 2).unwrap(), 0);
    assert_eq!(silent.pending().unwrap(), 3);
    silent.flush().unwrap();
    assert_eq!(silent.pending().unwrap(), 0);
}
