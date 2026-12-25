// SPDX-License-Identifier: MIT

//! Embedded EPUB media element scanning, header-only duration probing
//! (WAV, MP3, MP4/M4A/MOV), and visible placeholder generation mirroring `src/media.c`.

use exreader_core::document::{
    Document, EPUB_NS, MEDIA_AUTOPLAY, MEDIA_BACKGROUND, MEDIA_CONTROLS, MEDIA_COVER,
    MEDIA_DURATION_ESTIMATED, MEDIA_HIDDEN, MEDIA_LOOP, MEDIA_MUTED, MediaItem, MediaKind,
    MediaState, NodeKind, local_name,
};
use exreader_core::error::Result;
use exreader_core::text::{has_token, resolve_path};

use crate::xml::is_media_element;

const MEDIA_MAX_ITEMS: usize = 4_096;

/// Scan all media elements (`<audio>`, `<video>`, `<object>`, `<embed>`) in `doc`,
/// populate `doc.media`, and write visible placeholder labels into their reserved
/// leading text children.
pub fn scan_media(doc: &mut Document) -> Result<()> {
    let epub_type_key = format!("{EPUB_NS}type");
    let mut items = Vec::new();

    for i in 0..doc.nodes.len() {
        let kind = doc.nodes[i].kind;
        if kind == NodeKind::Text {
            continue;
        }
        let tag = doc.nodes[i]
            .name
            .as_deref()
            .map_or("", local_name)
            .to_owned();
        if !is_media_element(&tag) {
            continue;
        }
        let base = doc.nodes[i]
            .chapter
            .and_then(|ci| doc.chapters.get(ci))
            .or_else(|| doc.chapters.first())
            .map_or("", |c| c.path.as_str())
            .to_owned();
        let is_object = tag == "object";
        let placeholder = doc.nodes[i].first_child.filter(|&ph| {
            doc.nodes[ph].kind == NodeKind::Text
                && doc.nodes[ph].text.as_deref().is_some_and(str::is_empty)
        });
        let (cand, source_count) = pick_candidate(doc, &base, i, !is_object && tag != "embed");
        let declared_type = doc.nodes[i].attribute("type").unwrap_or("");
        if is_object && cand.state != MediaState::NoSource {
            let eff_type = if cand.media_type.is_empty() {
                declared_type
            } else {
                &cand.media_type
            };
            let lower = eff_type.to_ascii_lowercase();
            if lower.starts_with("image/")
                || lower.starts_with("text/")
                || lower.starts_with("application/xhtml")
            {
                continue;
            }
        }
        let media_kind = if tag == "audio" {
            MediaKind::Audio
        } else if tag == "video" {
            MediaKind::Video
        } else if cand.media_type.to_ascii_lowercase().starts_with("audio/") {
            MediaKind::Audio
        } else if cand.media_type.to_ascii_lowercase().starts_with("video/") {
            MediaKind::Video
        } else {
            MediaKind::Embedded
        };
        let mut flags = 0u32;
        if bool_attr(doc, i, "autoplay") {
            flags |= MEDIA_AUTOPLAY;
        }
        if bool_attr(doc, i, "loop") {
            flags |= MEDIA_LOOP;
        }
        if bool_attr(doc, i, "controls") {
            flags |= MEDIA_CONTROLS;
        }
        if bool_attr(doc, i, "muted") {
            flags |= MEDIA_MUTED;
        }
        if bool_attr(doc, i, "hidden") {
            flags |= MEDIA_HIDDEN;
        }
        if in_cover_context(doc, i, &epub_type_key) {
            flags |= MEDIA_COVER;
        }
        if media_kind == MediaKind::Audio
            && (flags & MEDIA_AUTOPLAY) != 0
            && (flags & MEDIA_LOOP) != 0
            && (flags & MEDIA_CONTROLS) == 0
        {
            flags |= MEDIA_BACKGROUND;
        }
        let duration_ms = if cand.state == MediaState::Available
            && let Some(res_idx) = cand.resource
        {
            probe_duration(doc, res_idx, &cand.media_type, &mut flags)
        } else {
            -1
        };
        let poster = if media_kind == MediaKind::Video
            && let Some(p) = doc.nodes[i].attribute("poster")
            && !has_scheme(p)
        {
            resolve_path(&base, p)
        } else {
            None
        };
        let mut item = MediaItem {
            kind: media_kind,
            state: cand.state,
            flags,
            element: i,
            placeholder,
            tag,
            src: cand.src,
            path: cand.path,
            media_type: cand.media_type,
            poster,
            duration_ms,
            source_count,
            label: String::new(),
        };
        item.label = make_label(&item);
        if items.len() >= MEDIA_MAX_ITEMS {
            continue;
        }
        if let Some(ph) = placeholder
            && (flags & MEDIA_HIDDEN) == 0
        {
            doc.nodes[ph].text = Some(item.label.clone());
        } else {
            item.placeholder = None;
        }
        items.push(item);
    }
    doc.media = items;
    Ok(())
}

struct Candidate {
    src: String,
    path: Option<String>,
    media_type: String,
    resource: Option<usize>,
    state: MediaState,
}

fn classify(
    doc: &Document,
    base: &str,
    reference: &str,
    declared_type: Option<&str>,
    want_media: bool,
) -> Candidate {
    let mut media_type = declared_type.unwrap_or("").to_owned();
    if reference.is_empty() {
        return Candidate {
            src: String::new(),
            path: None,
            media_type,
            resource: None,
            state: MediaState::NoSource,
        };
    }
    if has_scheme(reference) || reference.starts_with("//") {
        if media_type.is_empty()
            && let Some(guess) = extension_type(reference)
        {
            guess.clone_into(&mut media_type);
        }
        return Candidate {
            src: reference.to_owned(),
            path: None,
            media_type,
            resource: None,
            state: MediaState::Remote,
        };
    }
    let Some(path) = resolve_path(base, reference) else {
        return Candidate {
            src: reference.to_owned(),
            path: None,
            media_type,
            resource: None,
            state: MediaState::Missing,
        };
    };
    let resource = doc.resources.iter().position(|r| r.path == path);
    if let Some(ri) = resource
        && !doc.resources[ri].media_type.is_empty()
    {
        media_type.clone_from(&doc.resources[ri].media_type);
    } else if media_type.is_empty()
        && let Some(guess) = extension_type(&path)
    {
        guess.clone_into(&mut media_type);
    }
    let state = if resource.is_none() {
        MediaState::Missing
    } else {
        let lower = media_type.to_ascii_lowercase();
        let is_av = lower.starts_with("audio/") || lower.starts_with("video/");
        if !media_type.is_empty() && (is_legacy_type(&lower) || (want_media && !is_av)) {
            MediaState::Unsupported
        } else if want_media || is_av {
            MediaState::Available
        } else {
            MediaState::Unsupported
        }
    };
    Candidate {
        src: reference.to_owned(),
        path: Some(path),
        media_type,
        resource,
        state,
    }
}

fn pick_candidate(
    doc: &Document,
    base: &str,
    node_idx: usize,
    want_media: bool,
) -> (Candidate, usize) {
    let mut best = Candidate {
        src: String::new(),
        path: None,
        media_type: String::new(),
        resource: None,
        state: MediaState::NoSource,
    };
    let mut count = 0usize;
    let node = &doc.nodes[node_idx];
    let direct = node.attribute("src").or_else(|| node.attribute("data"));
    let parent_type = node.attribute("type");
    if let Some(ref_val) = direct.filter(|s| !s.is_empty()) {
        best = classify(doc, base, ref_val, parent_type, want_media);
        count += 1;
    }
    let mut child = node.first_child;
    while let Some(ci) = child {
        let k = &doc.nodes[ci];
        let tag = k.name.as_deref().map_or("", local_name);
        let cand = if tag == "source"
            && let Some(src) = k.attribute("src")
        {
            Some(classify(doc, base, src, k.attribute("type"), want_media))
        } else if tag == "param"
            && let (Some(name), Some(val)) = (k.attribute("name"), k.attribute("value"))
            && (name.eq_ignore_ascii_case("movie")
                || name.eq_ignore_ascii_case("src")
                || name.eq_ignore_ascii_case("url")
                || name.eq_ignore_ascii_case("filename"))
        {
            Some(classify(doc, base, val, parent_type, want_media))
        } else {
            None
        };
        if let Some(c) = cand {
            if count == 0
                || (best.state != MediaState::Available && c.state == MediaState::Available)
            {
                best = c;
            }
            count += 1;
        }
        child = k.next_sibling;
    }
    (best, count)
}

fn has_scheme(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let mut i = 1usize;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'+' | b'-' | b'.'))
    {
        i += 1;
    }
    i < bytes.len() && bytes[i] == b':'
}

fn is_legacy_type(lower: &str) -> bool {
    matches!(
        lower,
        "video/x-flv"
            | "video/x-ms-wmv"
            | "video/x-ms-asf"
            | "video/x-msvideo"
            | "audio/x-ms-wma"
            | "audio/x-realaudio"
            | "audio/vnd.rn-realaudio"
            | "application/vnd.rn-realmedia"
            | "video/vnd.rn-realvideo"
            | "audio/midi"
            | "audio/x-midi"
            | "audio/mid"
    )
}

fn extension_type(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let (_, ext) = name.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "mp3" => Some("audio/mpeg"),
        "m4a" => Some("audio/mp4"),
        "aac" => Some("audio/aac"),
        "wav" => Some("audio/wav"),
        "ogg" | "oga" => Some("audio/ogg"),
        "opus" => Some("audio/opus"),
        "flac" => Some("audio/flac"),
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "ogv" => Some("video/ogg"),
        "mov" => Some("video/quicktime"),
        "flv" => Some("video/x-flv"),
        "wmv" => Some("video/x-ms-wmv"),
        "wma" => Some("audio/x-ms-wma"),
        "avi" => Some("video/x-msvideo"),
        "swf" => Some("application/x-shockwave-flash"),
        "mid" | "midi" => Some("audio/midi"),
        "class" => Some("application/java-vm"),
        "jar" => Some("application/java-archive"),
        _ => None,
    }
}

fn bool_attr(doc: &Document, node: usize, name: &str) -> bool {
    doc.nodes[node]
        .attribute(name)
        .is_some_and(|v| v != "false")
}

fn in_cover_context(doc: &Document, node: usize, epub_type_key: &str) -> bool {
    if doc
        .chapters
        .first()
        .is_some_and(|c| c.path.to_ascii_lowercase().contains("cover"))
    {
        return true;
    }
    let mut cur = Some(node);
    while let Some(idx) = cur {
        let n = &doc.nodes[idx];
        if has_token(n.attribute(epub_type_key), "cover")
            || has_token(n.attribute("role"), "doc-cover")
        {
            return true;
        }
        cur = n.parent;
    }
    false
}

fn make_label(m: &MediaItem) -> String {
    let kind = match m.kind {
        MediaKind::Audio => "Audio",
        MediaKind::Video => "Video",
        MediaKind::Embedded => "Embedded media",
    };
    let name = m
        .path
        .as_deref()
        .map_or(m.src.as_str(), |p| p.rsplit('/').next().unwrap_or(p));
    match m.state {
        MediaState::Available => {
            if m.duration_ms >= 0 {
                let time = format_time(m.duration_ms);
                let prefix = if (m.flags & MEDIA_DURATION_ESTIMATED) != 0 {
                    "about "
                } else {
                    ""
                };
                format!("[{kind}: {name}, {prefix}{time}]")
            } else {
                format!("[{kind}: {name}, duration unknown]")
            }
        }
        MediaState::Missing => format!("[{kind} unavailable: {} is missing from this book]", m.src),
        MediaState::Unsupported => {
            if m.media_type.is_empty() {
                format!("[{kind} not supported: {name}]")
            } else {
                format!("[{kind} not supported: {name} ({})]", m.media_type)
            }
        }
        MediaState::Remote => format!("[{kind} is online: {} - not loaded]", m.src),
        MediaState::NoSource => format!("[{kind}: no source given]"),
    }
}

fn format_time(ms: i64) -> String {
    let s = (ms + 500) / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn probe_duration(doc: &Document, res_idx: usize, media_type: &str, flags: &mut u32) -> i64 {
    let Ok(bytes) = doc.resource_bytes(res_idx) else {
        return -1;
    };
    let lower = media_type.to_ascii_lowercase();
    if matches!(lower.as_str(), "audio/wav" | "audio/x-wav" | "audio/wave") {
        wav_ms(&bytes)
    } else if matches!(lower.as_str(), "audio/mpeg" | "audio/mp3") {
        let (ms, estimated) = mp3_ms(&bytes);
        if estimated && ms >= 0 {
            *flags |= MEDIA_DURATION_ESTIMATED;
        }
        ms
    } else if matches!(
        lower.as_str(),
        "audio/mp4" | "audio/x-m4a" | "video/mp4" | "video/quicktime" | "audio/aac"
    ) {
        mp4_box_ms(&bytes, 0)
    } else {
        -1
    }
}

fn wav_ms(b: &[u8]) -> i64 {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return -1;
    }
    let mut at = 12usize;
    let mut rate = 0u64;
    while at + 8 <= b.len() {
        let size = u64::from(u32::from_le_bytes([
            b[at + 4],
            b[at + 5],
            b[at + 6],
            b[at + 7],
        ]));
        if &b[at..at + 4] == b"fmt " && size >= 16 && at + 24 <= b.len() {
            rate = u64::from(u32::from_le_bytes([
                b[at + 16],
                b[at + 17],
                b[at + 18],
                b[at + 19],
            ]));
        } else if &b[at..at + 4] == b"data" {
            if rate == 0 {
                return -1;
            }
            let avail = (b.len() - at - 8) as u64;
            let len = size.min(avail);
            return i64::try_from(len.saturating_mul(1000) / rate).unwrap_or(i64::MAX);
        }
        let step = 8usize
            .saturating_add(size as usize)
            .saturating_add((size & 1) as usize);
        if step == 0 || step > b.len() - at {
            break;
        }
        at += step;
    }
    -1
}

fn mp4_box_ms(b: &[u8], depth: usize) -> i64 {
    let mut at = 0usize;
    while at + 8 <= b.len() {
        let mut size = u64::from(u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]));
        let mut head = 8usize;
        if size == 1 {
            if at + 16 > b.len() {
                return -1;
            }
            size = u64::from_be_bytes([
                b[at + 8],
                b[at + 9],
                b[at + 10],
                b[at + 11],
                b[at + 12],
                b[at + 13],
                b[at + 14],
                b[at + 15],
            ]);
            head = 16;
        } else if size == 0 {
            size = (b.len() - at) as u64;
        }
        if size < head as u64 || size > (b.len() - at) as u64 {
            return -1;
        }
        let end = at + size as usize;
        let payload = &b[at + head..end];
        if &b[at + 4..at + 8] == b"mvhd" {
            let (scale, length) = if payload.len() >= 20 && payload[0] == 0 {
                (
                    u64::from(u32::from_be_bytes([
                        payload[12],
                        payload[13],
                        payload[14],
                        payload[15],
                    ])),
                    u64::from(u32::from_be_bytes([
                        payload[16],
                        payload[17],
                        payload[18],
                        payload[19],
                    ])),
                )
            } else if payload.len() >= 32 && payload[0] == 1 {
                (
                    u64::from(u32::from_be_bytes([
                        payload[20],
                        payload[21],
                        payload[22],
                        payload[23],
                    ])),
                    u64::from_be_bytes([
                        payload[24],
                        payload[25],
                        payload[26],
                        payload[27],
                        payload[28],
                        payload[29],
                        payload[30],
                        payload[31],
                    ]),
                )
            } else {
                return -1;
            };
            return length
                .saturating_mul(1000)
                .checked_div(scale)
                .map_or(-1, |v| i64::try_from(v).unwrap_or(i64::MAX));
        }
        if depth < 3 && &b[at + 4..at + 8] == b"moov" {
            let v = mp4_box_ms(payload, depth + 1);
            if v >= 0 {
                return v;
            }
        }
        at = end;
    }
    -1
}

fn mp3_ms(b: &[u8]) -> (i64, bool) {
    const V1: [u64; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const V2: [u64; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];
    const SR1: [u64; 4] = [44_100, 48_000, 32_000, 0];

    let mut at = if b.len() > 10 && &b[0..3] == b"ID3" {
        10 + ((usize::from(b[6] & 127) << 21)
            | (usize::from(b[7] & 127) << 14)
            | (usize::from(b[8] & 127) << 7)
            | usize::from(b[9] & 127))
    } else {
        0
    };
    let end = b.len().min(at.saturating_add(65_536));
    while at + 4 <= end {
        let h = u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let version = (h >> 19) & 3;
        let layer = (h >> 17) & 3;
        let bi = ((h >> 12) & 15) as usize;
        let si = ((h >> 10) & 3) as usize;
        let mono = ((h >> 6) & 3) == 3;
        if (h & 0xffe0_0000) == 0xffe0_0000
            && version != 1
            && layer == 1
            && bi != 0
            && bi != 15
            && si != 3
        {
            let bitrate = (if version == 3 { V1[bi] } else { V2[bi] }) * 1000;
            let shift = if version == 3 {
                0
            } else if version == 2 {
                1
            } else {
                2
            };
            let rate = SR1[si] >> shift;
            let frame_samples = if version == 3 { 1152u64 } else { 576u64 };
            let xing = at
                + 4
                + if version == 3 {
                    if mono { 17 } else { 32 }
                } else if mono {
                    9
                } else {
                    17
                };
            if xing + 12 <= b.len()
                && (&b[xing..xing + 4] == b"Xing" || &b[xing..xing + 4] == b"Info")
                && (b[xing + 7] & 1) != 0
            {
                let frames = u64::from(u32::from_be_bytes([
                    b[xing + 8],
                    b[xing + 9],
                    b[xing + 10],
                    b[xing + 11],
                ]));
                if frames > 0 && rate > 0 {
                    return (
                        i64::try_from(
                            frames.saturating_mul(frame_samples).saturating_mul(1000) / rate,
                        )
                        .unwrap_or(i64::MAX),
                        false,
                    );
                }
            }
            if let Some(ms) = (b.len() - at)
                .saturating_mul(8000)
                .checked_div(usize::try_from(bitrate).unwrap_or(usize::MAX))
            {
                return (i64::try_from(ms).unwrap_or(i64::MAX), true);
            }
        }
        at += 1;
    }
    (-1, false)
}
