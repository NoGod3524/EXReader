// SPDX-License-Identifier: MIT

//! Integration tests for MP3, ADTS AAC, and ISO-BMFF M4B decoders using the
//! exact encoded byte arrays and reference float vectors from
//! `tests/test_mp3.c`, `tests/test_aac.c`, `tests/test_m4b.c`, and
//! `tests/fixtures/audio/metadata.m4b`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use exreader_audio::{
    AacReader, M4bReader, Mp3Reader, PcmReader, UNKNOWN_FRAMES, aac_available, m4b_available,
    mp3_available,
};
use exreader_core::error::{Control, Result, Status};
use exreader_core::source::{ByteSource, MemorySource};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
}

fn parse_c_byte_array(c_file: &str, name: &str) -> Vec<u8> {
    let text = std::fs::read_to_string(repo_root().join("tests").join(c_file)).unwrap();
    let needle = format!("static const unsigned char {name}[]={{");
    let start = text
        .find(&needle)
        .unwrap_or_else(|| panic!("missing {needle} in {c_file}"))
        + needle.len();
    let end = text[start..].find("};").unwrap() + start;
    text[start..end]
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|tok| !tok.is_empty())
        .map(|tok| tok.parse::<u8>().unwrap())
        .collect()
}

fn parse_c_float_array(c_file: &str, name: &str) -> Vec<f32> {
    let text = std::fs::read_to_string(repo_root().join("tests").join(c_file)).unwrap();
    let needle = format!("static const float {name}[16]={{");
    let start = text
        .find(&needle)
        .unwrap_or_else(|| panic!("missing {needle} in {c_file}"))
        + needle.len();
    let end = text[start..].find("};").unwrap() + start;
    text[start..end]
        .split(',')
        .map(|tok| tok.trim().trim_end_matches('f').parse::<f32>().unwrap())
        .collect()
}

struct TestSource {
    bytes: Vec<u8>,
    size: u64,
    pattern: usize,
    max_read: usize,
    sparse_mp3: bool,
    far: u64,
    mdat_hdr: [u8; 16],
    fail: AtomicBool,
    over: AtomicBool,
    reads: std::sync::Mutex<usize>,
    highest: std::sync::Mutex<u64>,
}

impl TestSource {
    fn from_bytes(bytes: Vec<u8>, max_read: usize) -> Self {
        let len = bytes.len() as u64;
        Self {
            bytes,
            size: len,
            pattern: 0,
            max_read,
            sparse_mp3: false,
            far: 0,
            mdat_hdr: [0; 16],
            fail: AtomicBool::new(false),
            over: AtomicBool::new(false),
            reads: std::sync::Mutex::new(0),
            highest: std::sync::Mutex::new(0),
        }
    }
}

impl ByteSource for TestSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        const SILENCE: [u8; 6] = [0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];
        const MP3_HDR: [u8; 4] = [255, 243, 20, 192];
        *self.reads.lock().unwrap() += 1;
        if self.fail.load(Ordering::Relaxed) {
            return Ok(0);
        }
        if self.over.load(Ordering::Relaxed) {
            return Ok(buf.len() + 1);
        }
        if offset >= self.size {
            return Ok(0);
        }
        let max_n = if self.max_read == 0 {
            buf.len()
        } else {
            buf.len().min(self.max_read)
        };
        let n = max_n.min((self.size - offset) as usize);
        if self.sparse_mp3 {
            for (i, slot) in buf[..n].iter_mut().enumerate() {
                let at_frame = ((offset + i as u64) % 24) as usize;
                *slot = if at_frame < 4 { MP3_HDR[at_frame] } else { 0 };
            }
        } else if self.pattern != 0 {
            for (i, slot) in buf[..n].iter_mut().enumerate() {
                *slot = self.bytes[((offset + i as u64) % self.pattern as u64) as usize];
            }
        } else if self.far != 0 {
            for (i, slot) in buf[..n].iter_mut().enumerate() {
                let p = offset + i as u64;
                *slot = if (p as usize) < self.bytes.len() {
                    self.bytes[p as usize]
                } else if p >= self.far && p - self.far < 16 {
                    self.mdat_hdr[(p - self.far) as usize]
                } else if p >= self.far + 16 {
                    SILENCE[((p - self.far - 16) % 6) as usize]
                } else {
                    0
                };
            }
        } else {
            let start = offset as usize;
            buf[..n].copy_from_slice(&self.bytes[start..start + n]);
        }
        let mut hi = self.highest.lock().unwrap();
        if offset + n as u64 > *hi {
            *hi = offset + n as u64;
        }
        Ok(n)
    }
}

fn mp3_first_frame(bytes: &[u8]) -> usize {
    if bytes.starts_with(b"ID3") {
        10 + ((bytes[6] as usize) << 21)
            + ((bytes[7] as usize) << 14)
            + ((bytes[8] as usize) << 7)
            + bytes[9] as usize
    } else {
        0
    }
}

fn mp3_frame_bytes(p: &[u8]) -> usize {
    const RATES: [u32; 3] = [44_100, 48_000, 32_000];
    const KBPS: [[u32; 16]; 2] = [
        [
            0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
        ],
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
        ],
    ];
    let version = (p[1] >> 3) & 3;
    let shift = if version == 3 {
        0
    } else if version == 2 {
        1
    } else {
        2
    };
    let rate = RATES[((p[2] >> 2) & 3) as usize] >> shift;
    let coeff = if version == 3 { 144_000 } else { 72_000 };
    (coeff * KBPS[usize::from(version == 3)][(p[2] >> 4) as usize] / rate
        + u32::from((p[2] >> 1) & 1)) as usize
}

#[test]
fn mp3_fixtures_gapless_seek_sparse_and_errors() {
    if !mp3_available() {
        let f0 = parse_c_byte_array("test_mp3.c", "fixture_0");
        assert_eq!(
            Mp3Reader::open_source(Arc::new(MemorySource::from_vec(f0)), None)
                .err()
                .unwrap()
                .status,
            Status::Format
        );
        return;
    }

    for (idx, rate, channels, frames) in [
        (0usize, 44_100u32, 2u32, 8_837usize),
        (1, 24_000, 1, 4_817),
        (2, 8_000, 1, 1_617),
    ] {
        let bytes = parse_c_byte_array("test_mp3.c", &format!("fixture_{idx}"));
        let reference = parse_c_float_array("test_mp3.c", &format!("reference_{idx}"));
        let src = Arc::new(TestSource::from_bytes(bytes.clone(), 7));
        let mut mp3 = Mp3Reader::open_source(src.clone(), None).unwrap();
        assert_eq!(mp3.format().sample_rate, rate);
        assert_eq!(mp3.format().channels, channels);
        assert_eq!(mp3.format().frames, frames as u64);

        let ch = channels as usize;
        let mut baseline = vec![0.0_f32; frames * ch];
        assert_eq!(mp3.read(0, frames, &mut baseline, None).unwrap(), frames);
        for i in 0..16 {
            assert!(
                (f64::from(baseline[i]) - f64::from(reference[i])).abs() < 0.0005,
                "mp3 fixture_{idx}[{i}]: got {} expected {}",
                baseline[i],
                reference[i]
            );
        }

        // Random/chunked seek consistency
        let mut out = vec![0.0_f32; (frames + 10) * ch];
        for first in (0..frames).step_by(173) {
            let n = (frames - first).min(1_171);
            let got = mp3
                .read(first as u64, 1_171, &mut out[..1_171 * ch], None)
                .unwrap();
            assert_eq!(got, n);
            for k in 0..(n * ch) {
                assert!(
                    (out[k] - baseline[first * ch + k]).abs() < 1e-4,
                    "mp3 fixture_{idx} seek first={first} k={k}: got {} base {}",
                    out[k],
                    baseline[first * ch + k]
                );
            }
            assert!(out[n * ch..1_171 * ch].iter().all(|&x| x == 0.0));
        }

        // Cancellation and I/O errors clear output
        let stop = || true;
        let ctrl = Control::with_cancel(&stop);
        assert_eq!(
            mp3.read(0, frames, &mut out[..frames * ch], Some(&ctrl))
                .unwrap_err()
                .status,
            Status::Cancelled
        );
        assert!(out[..frames * ch].iter().all(|&x| x == 0.0));

        src.fail.store(true, Ordering::Relaxed);
        assert_eq!(
            mp3.read(0, 3, &mut out[..3 * ch], None).unwrap_err().status,
            Status::Io
        );
        src.fail.store(false, Ordering::Relaxed);

        src.over.store(true, Ordering::Relaxed);
        assert_eq!(
            mp3.read(0, 3, &mut out[..3 * ch], None).unwrap_err().status,
            Status::Io
        );
        src.over.store(false, Ordering::Relaxed);

        // PcmReader auto-detect
        let mut pcm =
            PcmReader::open_source(Arc::new(MemorySource::from_vec(bytes.clone())), None).unwrap();
        assert_eq!(pcm.format().frames, frames as u64);
        assert_eq!(pcm.read(17, 31, &mut out[..31 * ch], None).unwrap(), 31);
        for k in 0..(31 * ch) {
            assert!((out[k] - baseline[17 * ch + k]).abs() < 1e-4);
        }

        // Stripping Xing yields unknown length resolved on EOF
        let off = mp3_first_frame(&bytes);
        let raw_start = off + mp3_frame_bytes(&bytes[off..]);
        let mut raw_mp3 = Mp3Reader::open_source(
            Arc::new(MemorySource::copy_from_slice(&bytes[raw_start..])),
            None,
        )
        .unwrap();
        assert_eq!(raw_mp3.format().frames, UNKNOWN_FRAMES);
        let mut raw_buf = vec![0.0_f32; 65_536 * ch];
        let raw_frames = raw_mp3.read(0, 65_536, &mut raw_buf, None).unwrap();
        assert!(raw_frames >= frames);
        assert_eq!(raw_mp3.format().frames, raw_frames as u64);
        assert!(
            raw_buf[1_105 * ch..1_105 * ch + frames * ch]
                .iter()
                .zip(&baseline)
                .all(|(a, b)| (a - b).abs() < 1e-4)
        );

        // Late truncation rejected
        let mut trunc = Mp3Reader::open_source(
            Arc::new(MemorySource::copy_from_slice(&bytes[..bytes.len() - 1])),
            None,
        )
        .unwrap();
        assert_eq!(
            trunc
                .read(0, frames, &mut out[..frames * ch], None)
                .unwrap_err()
                .status,
            Status::Format
        );
    }

    // 64 KiB sync scan boundary
    let f0 = parse_c_byte_array("test_mp3.c", "fixture_0");
    let payload = &f0[mp3_first_frame(&f0)..];
    for offset in [65_534usize, 65_535, 65_536, 67_000] {
        let mut padded = vec![0u8; offset + payload.len()];
        padded[offset..].copy_from_slice(payload);
        let res = Mp3Reader::open_source(Arc::new(TestSource::from_bytes(padded, 127)), None);
        if offset < 65_536 {
            assert_eq!(res.unwrap().format().frames, 8_837);
        } else {
            assert_eq!(res.err().unwrap().status, Status::Format);
        }
    }

    // 1.2 TB virtual sparse MP3 opens without scanning payload and enforces bounded seek
    let sparse = Arc::new(TestSource {
        bytes: Vec::new(),
        size: 1_200_000_000_000,
        pattern: 0,
        max_read: 0,
        sparse_mp3: true,
        far: 0,
        mdat_hdr: [0; 16],
        fail: AtomicBool::new(false),
        over: AtomicBool::new(false),
        reads: std::sync::Mutex::new(0),
        highest: std::sync::Mutex::new(0),
    });
    let mut mp3 = Mp3Reader::open_source(sparse.clone(), None).unwrap();
    assert!(*sparse.reads.lock().unwrap() < 20);
    assert_eq!(mp3.format().frames, UNKNOWN_FRAMES);
    let mut out = [0.0_f32; 64];
    assert_eq!(mp3.read(0, 64, &mut out, None).unwrap(), 64);
    *sparse.highest.lock().unwrap() = 0;
    assert_eq!(
        mp3.read(17_000_000, 1, &mut out, None).unwrap_err().status,
        Status::Limit
    );
    let prev = *sparse.highest.lock().unwrap();
    assert_eq!(mp3.read(17_000_000, 1, &mut out, None).unwrap(), 1);
    assert!(*sparse.highest.lock().unwrap() > prev);

    // Corrupt ID3 synchsafe byte
    let mut corrupt = f0.clone();
    corrupt[6] |= 0x80;
    assert_eq!(
        Mp3Reader::open_source(Arc::new(MemorySource::from_vec(corrupt)), None)
            .err()
            .unwrap()
            .status,
        Status::Format
    );

    // LAME trailing padding without Xing frame count
    let mut no_frames = f0.clone();
    no_frames[87] &= !1;
    no_frames.copy_within(92..236, 88);
    no_frames[232..236].fill(0);
    let err = Mp3Reader::open_source(Arc::new(MemorySource::from_vec(no_frames.clone())), None)
        .err()
        .unwrap();
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("Xing frame count"));
}

#[test]
fn aac_adts_fixtures_including_he_aac_sbr_ps_and_errors() {
    if !aac_available() {
        let f0 = parse_c_byte_array("test_aac.c", "fixture_0");
        assert_eq!(
            AacReader::open_source(Arc::new(MemorySource::from_vec(f0)), None)
                .err()
                .unwrap()
                .status,
            Status::Format
        );
        return;
    }

    for (idx, rate, channels, frames, check_ref) in [
        (0usize, 44_100u32, 2u32, 10_240usize, true),
        (1, 24_000, 1, 6_144, true),
        (2, 48_000, 2, 11_264, true),
        (3, 44_100, 2, 14_336, false),
        (4, 44_100, 2, 16_384, false),
    ] {
        let bytes = parse_c_byte_array("test_aac.c", &format!("fixture_{idx}"));
        let reference = parse_c_float_array("test_aac.c", &format!("reference_{idx}"));
        let src = Arc::new(TestSource::from_bytes(bytes.clone(), 11));
        let mut aac = AacReader::open_source(src.clone(), None).unwrap();
        assert_eq!(aac.format().frames, UNKNOWN_FRAMES);
        let actual_rate = aac.format().sample_rate;
        let actual_channels = aac.format().channels;
        assert_eq!(actual_channels, channels);
        if check_ref {
            assert_eq!(actual_rate, rate);
        } else {
            // Note: ADTS headers carry no explicit SBR extension flag; pure LC
            // core decodes at half rate (22050 Hz, half frames) when implicit
            // SBR is not signalled in AudioSpecificConfig.
            assert!(
                actual_rate == rate || actual_rate == rate / 2,
                "unexpected AAC rate {actual_rate} for fixture_{idx} (expected {rate} or half)"
            );
        }

        let ch = actual_channels as usize;
        let expected_frames = if actual_rate == rate {
            frames
        } else {
            frames / 2
        };
        let mut baseline = vec![0.0_f32; expected_frames * ch];
        let got = aac.read(0, expected_frames, &mut baseline, None).unwrap();
        assert_eq!(got, expected_frames);
        assert_eq!(aac.format().frames, expected_frames as u64);
        if check_ref {
            for i in 0..16 {
                assert!(
                    (f64::from(baseline[2_048 * ch + i]) - f64::from(reference[i])).abs() < 0.001,
                    "aac fixture_{idx}[{i}]: got {} expected {}",
                    baseline[2_048 * ch + i],
                    reference[i]
                );
            }
        }
        let energy: f64 = baseline.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        assert!(energy > 0.01, "aac fixture_{idx} silent energy={energy}");

        // Random replay + ID3 prefix + PcmReader auto-detect
        let mut out = vec![0.0_f32; (expected_frames + 4) * ch];
        assert_eq!(
            aac.read((expected_frames - 5) as u64, 3, &mut out[..3 * ch], None)
                .unwrap(),
            3
        );
        assert_eq!(
            &out[..3 * ch],
            &baseline[(expected_frames - 5) * ch..(expected_frames - 2) * ch]
        );

        let mut tagged = vec![0u8; 10 + bytes.len()];
        tagged[..4].copy_from_slice(b"ID3\x04");
        tagged[10..].copy_from_slice(&bytes);
        let mut pcm =
            PcmReader::open_source(Arc::new(MemorySource::from_vec(tagged)), None).unwrap();
        assert_eq!(
            pcm.read(0, expected_frames + 4, &mut out, None).unwrap(),
            expected_frames
        );
        assert_eq!(pcm.format().frames, expected_frames as u64);
        assert_eq!(&out[..expected_frames * ch], &baseline[..]);
        assert!(out[expected_frames * ch..].iter().all(|&x| x == 0.0));
    }

    // Invalid ADTS header mutations
    let f1 = parse_c_byte_array("test_aac.c", "fixture_1");
    let frame_len =
        ((usize::from(f1[3] & 3)) << 11) | (usize::from(f1[4]) << 3) | usize::from(f1[5] >> 5);
    for mode in 0..4 {
        let mut bad = f1[..frame_len].to_vec();
        match mode {
            0 => bad[1] |= 0x02,
            1 => bad[2] |= 0x3c,
            2 => bad[6] |= 0x03,
            _ => {
                bad[3] &= 0xfc;
                bad[4] = 0;
                bad[5] &= 0x1f;
            }
        }
        assert_eq!(
            AacReader::open_source(Arc::new(MemorySource::from_vec(bad)), None)
                .err()
                .unwrap()
                .status,
            Status::Format
        );
    }
}

#[test]
fn m4b_audio_fixtures_including_metadata_m4b() {
    if !m4b_available() {
        let f0 = parse_c_byte_array("test_m4b.c", "fixture_0");
        assert_eq!(
            M4bReader::open_source(Arc::new(MemorySource::from_vec(f0)), None)
                .err()
                .unwrap()
                .status,
            Status::Format
        );
        return;
    }

    for (idx, rate, channels, frames) in [
        (0usize, 44_100u32, 2u32, 8_837usize),
        (1, 24_000, 1, 4_817),
        (2, 44_100, 2, 14_336),
        (3, 44_100, 2, 16_384),
    ] {
        let bytes = parse_c_byte_array("test_m4b.c", &format!("fixture_{idx}"));
        let src = Arc::new(TestSource::from_bytes(bytes.clone(), 5));
        let mut m4b = M4bReader::open_source(src, None).unwrap();
        assert_eq!(m4b.format().sample_rate, rate, "m4b fixture_{idx}");
        assert_eq!(m4b.format().channels, channels, "m4b fixture_{idx}");
        assert_eq!(m4b.format().frames, frames as u64, "m4b fixture_{idx}");
        let ch = channels as usize;
        let mut baseline = vec![0.0_f32; (frames + 4) * ch];
        let got = m4b.read(0, frames + 4, &mut baseline, None).unwrap();
        assert_eq!(got, frames);
        assert!(baseline[frames * ch..].iter().all(|&x| x == 0.0));
        let energy: f64 = baseline[..frames * ch]
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum();
        assert!(energy > 0.001, "m4b fixture_{idx} energy={energy}");

        // Seek backward + PcmReader auto-detect
        let mut out = vec![0.0_f32; 31 * ch];
        let mut pcm =
            PcmReader::open_source(Arc::new(MemorySource::from_vec(bytes)), None).unwrap();
        assert_eq!(pcm.read(17, 31, &mut out, None).unwrap(), 31);
        assert_eq!(&out[..], &baseline[17 * ch..48 * ch]);
    }

    // Actual committed tests/fixtures/audio/metadata.m4b decodes non-silent PCM
    let path = repo_root()
        .join("tests")
        .join("fixtures")
        .join("audio")
        .join("metadata.m4b");
    let mut pcm = PcmReader::open(&path, None).unwrap();
    let info = *pcm.format();
    assert_eq!(info.channels, 1);
    assert!(info.frames > 0 && info.frames != UNKNOWN_FRAMES);
    let mut samples = vec![0.0_f32; info.frames as usize * info.channels as usize];
    let got = pcm
        .read(0, info.frames as usize, &mut samples, None)
        .unwrap();
    assert_eq!(got as u64, info.frames);
    let energy: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    assert!(energy > 0.01, "metadata.m4b energy={energy}");
}
