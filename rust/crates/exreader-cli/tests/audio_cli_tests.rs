// SPDX-License-Identifier: MIT

//! CLI integration tests for `exreader audio` subcommands.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_exreader")
}

fn repo_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
}

fn run_json(args: &[&str]) -> Value {
    let out = Command::new(cli_bin())
        .args(args)
        .output()
        .expect("spawn cli");
    assert!(
        out.status.success(),
        "cli failed {:?}: stderr={}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid json stdout")
}

#[test]
fn audio_cli_backends_info_inspect_decode_and_ssml() {
    let backends = run_json(&["audio", "backends", "--json"]);
    assert_eq!(backends["version"], "3.33.0");
    assert_eq!(backends["wave"], true);
    assert_eq!(backends["flac"], true);
    assert_eq!(backends["mp3"], true);
    assert_eq!(backends["aac"], true);
    assert_eq!(backends["m4b"], true);
    assert_eq!(backends["m4b_inspect"], true);
    assert_eq!(backends["stretch"], true);
    assert!(backends["output_backend"].is_null());

    let fixtures = repo_fixtures();
    let wav = fixtures.join("audio").join("pcm.wav");
    let m4b = fixtures.join("audio").join("metadata.m4b");
    let epub = fixtures.join("sample.epub");

    let wav_info = run_json(&["audio", "info", wav.to_str().unwrap(), "--json"]);
    assert_eq!(wav_info["channels"], 1);
    assert_eq!(wav_info["frames"], 3_200);

    let m4b_info = run_json(&["audio", "info", m4b.to_str().unwrap(), "--json"]);
    assert_eq!(m4b_info["channels"], 1);
    assert_eq!(m4b_info["chapter_count"], 2);
    assert_eq!(m4b_info["has_cover"], true);

    let tmp = std::env::temp_dir().join(format!("exreader_audio_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let cover_out = tmp.join("cover.jpg");
    let ins = run_json(&[
        "audio",
        "inspect",
        m4b.to_str().unwrap(),
        "--cover",
        cover_out.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(ins["duration_ms"], 200);
    assert_eq!(ins["chapters"].as_array().unwrap().len(), 2);
    assert_eq!(ins["cover"]["media_type"], "image/jpeg");
    let baseline_jpg = std::fs::read(fixtures.join("pdf-images").join("baseline.jpg")).unwrap();
    assert_eq!(std::fs::read(&cover_out).unwrap(), baseline_jpg);

    // Decode WAV -> f32le and M4B -> WAV with WSOLA stretch
    let raw_out = tmp.join("pcm.f32");
    let dec_raw = run_json(&[
        "audio",
        "decode",
        wav.to_str().unwrap(),
        raw_out.to_str().unwrap(),
        "--format",
        "f32le",
        "--json",
    ]);
    assert_eq!(dec_raw["frames"], 3_200);
    assert_eq!(dec_raw["bytes"], 3_200 * 4);
    assert!(dec_raw["rms"].as_f64().unwrap() > 0.01);

    let m4b_wav = tmp.join("decoded.wav");
    let dec_m4b = run_json(&[
        "audio",
        "decode",
        m4b.to_str().unwrap(),
        m4b_wav.to_str().unwrap(),
        "--rate",
        "1.5",
        "--json",
    ]);
    assert!(dec_m4b["frames"].as_u64().unwrap() > 0);
    assert!(dec_m4b["rms"].as_f64().unwrap() > 0.01);
    assert!(std::fs::metadata(&m4b_wav).unwrap().len() > 44);

    // Refuse overwriting input file
    let bad = Command::new(cli_bin())
        .args([
            "audio",
            "decode",
            wav.to_str().unwrap(),
            wav.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad.status.success());

    // SSML generation from sample.epub
    let ssml = run_json(&[
        "audio",
        "ssml",
        epub.to_str().unwrap(),
        "--max-chars",
        "200",
        "--json",
    ]);
    assert!(ssml["ssml"].as_str().unwrap().starts_with("<speak "));
    assert!(ssml["characters"].as_u64().unwrap() > 0);

    let _ = std::fs::remove_dir_all(&tmp);
}
