// SPDX-License-Identifier: MIT

//! CLI subcommands for audio (`info`, `inspect`, `decode`, `ssml`, `backends`).

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use exreader::reflow::{Publication, SsmlPosition, document_ssml};
use exreader::{
    AUDIO_VERSION, Error, M4bInspection, MAX_AUDIO_READ_FRAMES, PcmReader, Result, Stretch,
    UNKNOWN_FRAMES, aac_available, audio_output_backend, m4b_available, mp3_available,
};

#[derive(Args)]
pub(crate) struct AudioArgs {
    #[command(subcommand)]
    pub(crate) command: AudioCommand,
}

#[derive(Subcommand)]
pub(crate) enum AudioCommand {
    /// Report compiled codec backends and optional native output endpoint.
    Backends {
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Probe audio stream format, duration, and (for M4A/M4B) container metadata.
    Info {
        /// Input audio file path (WAV, FLAC, MP3, ADTS AAC, M4A, or M4B).
        file: PathBuf,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Inspect ISO-BMFF M4A/M4B metadata, chapters, and cover art (works without AAC).
    Inspect {
        /// Input M4A/M4B file path.
        file: PathBuf,
        /// Optional explicit output path for embedded JPEG/PNG cover art.
        #[arg(long)]
        cover: Option<PathBuf>,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Decode audio samples to a RIFF/WAVE float32 file or raw little-endian f32 PCM.
    Decode {
        /// Input audio file path.
        file: PathBuf,
        /// Explicit output path (must differ from input; input is never modified).
        output: PathBuf,
        /// First frame index to decode.
        #[arg(long, default_value_t = 0)]
        first: u64,
        /// Maximum frames to decode (0 decodes to EOF).
        #[arg(long, default_value_t = 0)]
        frames: u64,
        /// Output format: `wav` (IEEE float32 RIFF/WAVE) or `f32le` (raw interleaved PCM).
        #[arg(long, default_value = "wav")]
        format: String,
        /// Optional pitch-preserving WSOLA time-stretch rate in [0.5, 2.0].
        #[arg(long)]
        rate: Option<f64>,
        /// Emit machine-readable JSON summary output.
        #[arg(long)]
        json: bool,
    },
    /// Generate a W3C SSML 1.0 chunk from a reflow publication.
    Ssml {
        /// Input reflow document path (e.g., EPUB, TXT, HTML, FB2, DOCX).
        file: PathBuf,
        /// Part index to start at.
        #[arg(long, default_value_t = 0)]
        part: usize,
        /// UTF-8 byte offset within the part.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// DOM node index within the part.
        #[arg(long, default_value_t = 0)]
        node: usize,
        /// Maximum emitted Unicode characters (0 uses default 800).
        #[arg(long, default_value_t = 0)]
        max_chars: usize,
        /// Hint bitmask (1=notes, 2=images, 4=tables).
        #[arg(long, default_value_t = 0)]
        hints: u32,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
}

fn ensure_distinct_output(input: &Path, output: &Path) -> Result<()> {
    let in_abs = std::fs::canonicalize(input)
        .map_err(|err| Error::io(format!("Cannot resolve input path: {err}")))?;
    if output.exists()
        && let Ok(out_abs) = std::fs::canonicalize(output)
        && out_abs == in_abs
    {
        return Err(Error::argument("Output path must differ from input path"));
    }
    if input == output {
        return Err(Error::argument("Output path must differ from input path"));
    }
    Ok(())
}

fn write_wav_f32(sample_rate: u32, channels: u32, samples: &[f32]) -> Result<Vec<u8>> {
    let data_bytes = samples
        .len()
        .checked_mul(4)
        .ok_or_else(|| Error::limit("WAV output exceeds size limit"))?;
    let riff_size = data_bytes
        .checked_add(36)
        .ok_or_else(|| Error::limit("WAV output exceeds RIFF size limit"))?;
    let riff_u32 = u32::try_from(riff_size)
        .map_err(|_| Error::limit("WAV output exceeds 4 GiB RIFF ceiling"))?;
    let data_u32 = data_bytes as u32;
    let align = (channels * 4) as u16;
    let byte_rate = sample_rate * u32::from(align);

    let mut out = Vec::with_capacity(riff_size + 8);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_u32.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&align.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_u32.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    Ok(out)
}

fn duration_ms_for_frames(frames: u64, sample_rate: u32) -> Option<u64> {
    if frames == UNKNOWN_FRAMES || sample_rate == 0 {
        return None;
    }
    let sr = u64::from(sample_rate);
    Some((frames / sr) * 1_000 + (frames % sr) * 1_000 / sr)
}

fn print_json(value: &serde_json::Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| Error::io(format!("JSON serialization failed: {err}")))?;
    println!("{text}");
    Ok(())
}

fn compute_stats(samples: &[f32]) -> (f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let mut energy = 0.0_f64;
    let mut peak = 0.0_f64;
    for &s in samples {
        let v = f64::from(s);
        energy += v * v;
        let a = v.abs();
        if a > peak {
            peak = a;
        }
    }
    ((energy / samples.len() as f64).sqrt(), peak)
}

fn decode_all_frames(
    pcm: &mut PcmReader,
    first: u64,
    max_frames: u64,
    rate: Option<f64>,
) -> Result<(Vec<f32>, u64)> {
    let info = *pcm.format();
    let channels = info.channels as usize;
    let mut buf = vec![0.0_f32; 4_096 * channels];
    let mut raw = Vec::new();
    let mut pos = first;
    let mut read_total = 0u64;

    loop {
        if max_frames != 0 && read_total >= max_frames {
            break;
        }
        let want = if max_frames != 0 {
            ((max_frames - read_total).min(4_096)).min(MAX_AUDIO_READ_FRAMES as u64) as usize
        } else {
            4_096
        };
        let got = pcm.read(pos, want, &mut buf[..want * channels], None)?;
        if got == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..got * channels]);
        pos += got as u64;
        read_total += got as u64;
    }

    if let Some(speed) = rate {
        let mut stretch = Stretch::create(info.sample_rate, info.channels, speed)?;
        let mut out = Vec::new();
        let mut pull_buf = vec![0.0_f32; 4_096 * channels];
        let mut at = 0usize;
        while at < raw.len() / channels {
            let chunk = (raw.len() / channels - at).min(MAX_AUDIO_READ_FRAMES);
            let accepted = stretch.push(&raw[at * channels..], chunk, None)?;
            at += accepted;
            loop {
                let got = stretch.pull(&mut pull_buf, 4_096, None)?;
                if got == 0 {
                    break;
                }
                out.extend_from_slice(&pull_buf[..got * channels]);
            }
            if accepted == 0 {
                return Err(Error::format(
                    "WSOLA time stretch stalled under backpressure",
                ));
            }
        }
        stretch.finish()?;
        loop {
            let got = stretch.pull(&mut pull_buf, 4_096, None)?;
            if got == 0 {
                break;
            }
            out.extend_from_slice(&pull_buf[..got * channels]);
        }
        let out_frames = (out.len() / channels) as u64;
        Ok((out, out_frames))
    } else {
        Ok((raw, read_total))
    }
}

pub(crate) fn cmd_audio(args: &AudioArgs) -> Result<()> {
    match &args.command {
        AudioCommand::Backends { json } => {
            let output_backend = audio_output_backend();
            if *json {
                print_json(&serde_json::json!({
                    "version": AUDIO_VERSION,
                    "wave": true,
                    "flac": true,
                    "mp3": mp3_available(),
                    "aac": aac_available(),
                    "m4b": m4b_available(),
                    "m4b_inspect": true,
                    "stretch": true,
                    "output_backend": output_backend,
                }))
            } else {
                println!(
                    "version={AUDIO_VERSION} wave=true flac=true mp3={} aac={} m4b={} output={}",
                    mp3_available(),
                    aac_available(),
                    m4b_available(),
                    output_backend.unwrap_or("none")
                );
                Ok(())
            }
        }
        AudioCommand::Info { file, json } => {
            let pcm = PcmReader::open(file, None)?;
            let info = *pcm.format();
            let frames = (info.frames != UNKNOWN_FRAMES).then_some(info.frames);
            let duration_ms = duration_ms_for_frames(info.frames, info.sample_rate);
            let inspection = M4bInspection::inspect(file, None).ok();
            if *json {
                let mut val = serde_json::json!({
                    "sample_rate": info.sample_rate,
                    "channels": info.channels,
                    "channel_mask": info.channel_mask,
                    "frames": frames,
                    "duration_ms": duration_ms,
                });
                if let Some(ins) = inspection {
                    val["metadata_count"] = serde_json::json!(ins.metadata().len());
                    val["chapter_count"] = serde_json::json!(ins.chapters().len());
                    val["has_cover"] = serde_json::json!(ins.cover().is_some());
                }
                print_json(&val)
            } else {
                println!(
                    "sample_rate={} channels={} channel_mask={} frames={} duration_ms={}",
                    info.sample_rate,
                    info.channels,
                    info.channel_mask,
                    frames.map_or_else(|| "unknown".to_owned(), |f| f.to_string()),
                    duration_ms.map_or_else(|| "unknown".to_owned(), |d| d.to_string()),
                );
                Ok(())
            }
        }
        AudioCommand::Inspect { file, cover, json } => {
            let ins = M4bInspection::inspect(file, None)?;
            if let Some(cover_path) = cover {
                ensure_distinct_output(file, cover_path)?;
                let Some(cov) = ins.cover() else {
                    return Err(Error::format("No cover art embedded in ISO-BMFF file"));
                };
                std::fs::write(cover_path, &cov.data)
                    .map_err(|err| Error::io(format!("Cannot write cover art: {err}")))?;
            }
            let dur = (ins.duration() != UNKNOWN_FRAMES).then_some(ins.duration());
            if *json {
                let metadata: Vec<_> = ins
                    .metadata()
                    .iter()
                    .map(|e| serde_json::json!({ "key": e.key, "value": e.value }))
                    .collect();
                let chapters: Vec<_> = ins
                    .chapters()
                    .iter()
                    .map(|c| {
                        serde_json::json!({
                            "id": c.id,
                            "title": c.title,
                            "start_ms": c.start_ms,
                            "end_ms": (c.end_ms != UNKNOWN_FRAMES).then_some(c.end_ms),
                        })
                    })
                    .collect();
                let cover_json = ins.cover().map(|c| {
                    serde_json::json!({
                        "size": c.data.len(),
                        "media_type": c.media_type,
                    })
                });
                print_json(&serde_json::json!({
                    "duration_ms": dur,
                    "metadata": metadata,
                    "chapters": chapters,
                    "cover": cover_json,
                }))
            } else {
                println!(
                    "duration_ms={}",
                    dur.map_or_else(|| "unknown".to_owned(), |d| d.to_string())
                );
                for entry in ins.metadata() {
                    println!("meta\t{}\t{}", entry.key, entry.value);
                }
                for ch in ins.chapters() {
                    println!(
                        "chapter\t{}\t{}\t{}\t{}",
                        ch.id,
                        ch.start_ms,
                        if ch.end_ms == UNKNOWN_FRAMES {
                            "unknown".to_owned()
                        } else {
                            ch.end_ms.to_string()
                        },
                        ch.title
                    );
                }
                if let Some(cov) = ins.cover() {
                    println!("cover\t{}\t{}", cov.media_type, cov.data.len());
                }
                Ok(())
            }
        }
        AudioCommand::Decode {
            file,
            output,
            first,
            frames,
            format,
            rate,
            json,
        } => {
            ensure_distinct_output(file, output)?;
            if format != "wav" && format != "f32le" {
                return Err(Error::argument("Expected --format wav or f32le"));
            }
            let mut pcm = PcmReader::open(file, None)?;
            let info = *pcm.format();
            let (samples, out_frames) = decode_all_frames(&mut pcm, *first, *frames, *rate)?;
            let (rms, peak) = compute_stats(&samples);
            let bytes = if format == "wav" {
                write_wav_f32(info.sample_rate, info.channels, &samples)?
            } else {
                let mut raw = Vec::with_capacity(samples.len() * 4);
                for &s in &samples {
                    raw.extend_from_slice(&s.to_le_bytes());
                }
                raw
            };
            std::fs::write(output, &bytes)
                .map_err(|err| Error::io(format!("Cannot write decoded audio: {err}")))?;
            if *json {
                print_json(&serde_json::json!({
                    "sample_rate": info.sample_rate,
                    "channels": info.channels,
                    "frames": out_frames,
                    "bytes": bytes.len(),
                    "format": format,
                    "rms": rms,
                    "peak": peak,
                }))
            } else {
                println!(
                    "decoded frames={out_frames} sample_rate={} channels={} bytes={} rms={rms:.6} peak={peak:.6}",
                    info.sample_rate,
                    info.channels,
                    bytes.len()
                );
                Ok(())
            }
        }
        AudioCommand::Ssml {
            file,
            part,
            offset,
            node,
            max_chars,
            hints,
            json,
        } => {
            let publication = Publication::open(file)?;
            let chunk = document_ssml(
                &publication,
                SsmlPosition {
                    part: *part,
                    offset: *offset,
                    node: *node,
                },
                *max_chars,
                *hints,
                None,
            )?;
            if *json {
                let sentences: Vec<_> = chunk
                    .sentences
                    .iter()
                    .map(|s| {
                        serde_json::json!({
                            "part": s.part,
                            "start_offset": s.start_offset,
                            "end_offset": s.end_offset,
                            "ssml_start": s.ssml_start,
                            "ssml_end": s.ssml_end,
                        })
                    })
                    .collect();
                print_json(&serde_json::json!({
                    "ssml": chunk.ssml,
                    "characters": chunk.characters,
                    "sentences": sentences,
                    "next": {
                        "part": chunk.next.part,
                        "offset": chunk.next.offset,
                        "node": chunk.next.node,
                    },
                    "end": chunk.end,
                }))
            } else {
                println!("{}", chunk.ssml);
                Ok(())
            }
        }
    }
}
