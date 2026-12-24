// SPDX-License-Identifier: MIT

//! Independent ISO-BMFF metadata, cover art, and chapter inspector mirroring
//! `exr_m4b_inspect*` in `include/exr/audio.h` and `src/m4b_metadata.c`.
//!
//! Available regardless of whether the `aac` codec feature is enabled.

use std::path::Path;

use exreader_core::error::{Control, Error, Result, Stage, poll_control};
use exreader_core::source::{ByteSource, FileSource};
use exreader_core::text::MetadataEntry;

use crate::bmff::{BmffBox, BmffReader, be16, be32, be64, box_type};
use crate::timeline::AudioChapter;

const MAX_INSPECT_READ_BYTES: u64 = 33_554_432;
const MAX_COVER_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 65_536;
const MAX_METADATA_COUNT: usize = 256;
const MAX_METADATA_TEXT_BUDGET: usize = 1024 * 1024;

/// Embedded cover art bytes and verified MIME type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M4bCover {
    /// Raw encoded JPEG or PNG bytes.
    pub data: Vec<u8>,
    /// MIME type (`"image/jpeg"` or `"image/png"`).
    pub media_type: &'static str,
}

/// Immutable ISO-BMFF metadata snapshot (`exr_m4b_inspection`).
#[derive(Debug, Clone)]
pub struct M4bInspection {
    duration_ms: u64,
    metadata: Vec<MetadataEntry>,
    text_bytes: usize,
    chapters: Vec<AudioChapter>,
    cover: Option<M4bCover>,
}

fn decode_string_value(data: &[u8], kind: u32) -> Result<String> {
    if !matches!(kind, 0..=2) {
        return Err(Error::format("Unsupported ISO-BMFF text data type"));
    }
    if data.len() > MAX_TEXT_BYTES {
        return Err(Error::limit("ISO-BMFF text exceeds 64 KiB"));
    }
    let out = if kind == 2 {
        if (data.len() & 1) != 0 {
            return Err(Error::format("Odd UTF-16BE metadata length"));
        }
        let mut at = if data.len() >= 2 && data[0] == 0xfe && data[1] == 0xff {
            2
        } else {
            0
        };
        let mut end = data.len();
        if end >= 2 && data[end - 1] == 0 && data[end - 2] == 0 && end >= at + 2 {
            end -= 2;
        }
        let mut s = String::new();
        while at < end {
            let mut cp = be16(&data[at..]);
            at += 2;
            if (0xd800..=0xdbff).contains(&cp) {
                if end - at < 2 {
                    return Err(Error::encoding("Invalid ISO-BMFF UTF text"));
                }
                let low = be16(&data[at..]);
                at += 2;
                if !(0xdc00..=0xdfff).contains(&low) {
                    return Err(Error::encoding("Invalid ISO-BMFF UTF text"));
                }
                cp = 0x10000 + ((cp - 0xd800) << 10) + (low - 0xdc00);
            } else if (0xdc00..=0xdfff).contains(&cp) {
                return Err(Error::encoding("Invalid ISO-BMFF UTF text"));
            }
            if cp == 0 {
                return Err(Error::encoding("Invalid ISO-BMFF UTF text"));
            }
            let ch =
                char::from_u32(cp).ok_or_else(|| Error::encoding("Invalid ISO-BMFF UTF text"))?;
            s.push(ch);
        }
        s
    } else {
        let slice = if !data.is_empty() && *data.last().unwrap_or(&1) == 0 {
            &data[..data.len() - 1]
        } else {
            data
        };
        if slice.contains(&0) {
            return Err(Error::encoding("Invalid ISO-BMFF UTF text"));
        }
        std::str::from_utf8(slice)
            .map_err(|_| Error::encoding("Invalid ISO-BMFF UTF text"))?
            .to_owned()
    };
    if out.len() > MAX_TEXT_BYTES {
        return Err(Error::limit("Decoded ISO-BMFF text exceeds 64 KiB"));
    }
    Ok(out)
}

fn standard_ilst_key(kind: u32) -> Option<&'static str> {
    match kind {
        k if k == box_type(0xa9, b'n', b'a', b'm') => Some("http://purl.org/dc/terms/title"),
        k if k == box_type(0xa9, b'A', b'R', b'T') || k == box_type(b'a', b'A', b'R', b'T') => {
            Some("http://purl.org/dc/terms/creator")
        }
        k if k == box_type(0xa9, b'w', b'r', b't') => Some("http://purl.org/dc/terms/contributor"),
        k if k == box_type(0xa9, b'd', b'a', b'y') => Some("http://purl.org/dc/terms/date"),
        k if k == box_type(0xa9, b'c', b'm', b't') || k == box_type(b'd', b'e', b's', b'c') => {
            Some("http://purl.org/dc/terms/description")
        }
        k if k == box_type(b'c', b'p', b'r', b't') => Some("http://purl.org/dc/terms/rights"),
        k if k == box_type(0xa9, b'g', b'e', b'n') => {
            Some("http://ns.adobe.com/xmp/1.0/DynamicMedia/genre")
        }
        k if k == box_type(0xa9, b'a', b'l', b'b') => {
            Some("http://ns.adobe.com/xmp/1.0/DynamicMedia/album")
        }
        _ => None,
    }
}

fn named_key(name: &str, quicktime: bool) -> Option<&'static str> {
    const NAMES: [(&str, &str, &str, &str); 9] = [
        (
            "com.apple.quicktime.title",
            "TITLE",
            "title",
            "http://purl.org/dc/terms/title",
        ),
        (
            "com.apple.quicktime.author",
            "AUTHOR",
            "author",
            "http://purl.org/dc/terms/creator",
        ),
        (
            "com.apple.quicktime.artist",
            "ARTIST",
            "artist",
            "http://purl.org/dc/terms/creator",
        ),
        (
            "com.apple.quicktime.description",
            "DESCRIPTION",
            "description",
            "http://purl.org/dc/terms/description",
        ),
        (
            "com.apple.quicktime.comment",
            "COMMENT",
            "comment",
            "http://purl.org/dc/terms/description",
        ),
        (
            "com.apple.quicktime.copyright",
            "COPYRIGHT",
            "copyright",
            "http://purl.org/dc/terms/rights",
        ),
        (
            "com.apple.quicktime.creationdate",
            "DATE",
            "date",
            "http://purl.org/dc/terms/date",
        ),
        (
            "com.apple.quicktime.genre",
            "GENRE",
            "genre",
            "http://ns.adobe.com/xmp/1.0/DynamicMedia/genre",
        ),
        (
            "com.apple.quicktime.album",
            "ALBUM",
            "album",
            "http://ns.adobe.com/xmp/1.0/DynamicMedia/album",
        ),
    ];
    for (mdta, freeform, plain, uri) in NAMES {
        if (quicktime && (name == mdta || name == plain)) || (!quicktime && name == freeform) {
            return Some(uri);
        }
    }
    None
}

fn push_key_part(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &c in bytes {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
            out.push(c as char);
        } else {
            out.push('%');
            out.push(HEX[(c >> 4) as usize] as char);
            out.push(HEX[(c & 15) as usize] as char);
        }
    }
}

fn read_text_box(io: &mut BmffReader<'_>, b: BmffBox) -> Result<String> {
    let mut header = [0u8; 4];
    io.header(b, &mut header)?;
    if be32(&header) != 0 {
        return Err(Error::format(
            "Unsupported freeform metadata text version/flags",
        ));
    }
    let size = b.end - b.data - 4;
    if size > MAX_TEXT_BYTES as u64 {
        return Err(Error::limit("Freeform metadata name exceeds 64 KiB"));
    }
    let mut bytes = vec![0u8; size as usize];
    io.read(b.data + 4, &mut bytes)?;
    decode_string_value(&bytes, 1)
}

fn read_freeform_key(io: &mut BmffReader<'_>, item: BmffBox) -> Result<String> {
    let mean = io.child_req(item, box_type(b'm', b'e', b'a', b'n'))?;
    let name = io.child_req(item, box_type(b'n', b'a', b'm', b'e'))?;
    let space = read_text_box(io, mean)?;
    let text = read_text_box(io, name)?;
    if space.is_empty() || text.is_empty() {
        return Err(Error::format("Empty freeform metadata mean/name"));
    }
    let key = if space == "com.apple.iTunes"
        && let Some(std_key) = named_key(&text, false)
    {
        std_key.to_owned()
    } else {
        let mut out = String::from("----:");
        push_key_part(&mut out, space.as_bytes());
        out.push(':');
        push_key_part(&mut out, text.as_bytes());
        out
    };
    if key.len() > MAX_TEXT_BYTES {
        return Err(Error::limit("Freeform metadata key exceeds 64 KiB"));
    }
    Ok(key)
}

fn read_metadata_keys(io: &mut BmffReader<'_>, b: BmffBox) -> Result<Vec<Option<String>>> {
    let mut header = [0u8; 8];
    io.header(b, &mut header)?;
    if be32(&header[..4]) != 0 {
        return Err(Error::format("Unsupported metadata keys version/flags"));
    }
    let count = be32(&header[4..8]) as usize;
    if count > MAX_METADATA_COUNT {
        return Err(Error::limit("ISO-BMFF metadata exceeds 256 keys"));
    }
    let mut keys = Vec::with_capacity(count);
    let mut at = b.data + 8;
    let mut total = 0usize;
    for _ in 0..count {
        if b.end - at < 8 {
            return Err(Error::format("Truncated metadata key entry"));
        }
        io.read(at, &mut header)?;
        let size = u64::from(be32(&header[..4]));
        let kind = be32(&header[4..8]);
        if size < 8 || size > b.end - at {
            return Err(Error::format("Invalid metadata key entry size"));
        }
        let body = (size - 8) as usize;
        if body > MAX_TEXT_BYTES || body > MAX_METADATA_TEXT_BUDGET - total {
            return Err(Error::limit("Metadata key text exceeds budget"));
        }
        total += body;
        if kind == box_type(b'm', b'd', b't', b'a') {
            let mut bytes = vec![0u8; body];
            io.read(at + 8, &mut bytes)?;
            let text = decode_string_value(&bytes, 1)?;
            if text.is_empty() {
                return Err(Error::format("Empty mdta metadata key"));
            }
            let key = if let Some(std_key) = named_key(&text, true) {
                std_key.to_owned()
            } else {
                format!("mdta:{text}")
            };
            if key.len() > MAX_TEXT_BYTES {
                return Err(Error::limit("Metadata key exceeds 64 KiB"));
            }
            keys.push(Some(key));
        } else {
            keys.push(None);
        }
        at += size;
    }
    if at != b.end {
        return Err(Error::format("Trailing metadata key entries"));
    }
    Ok(keys)
}

fn read_metadata_value(
    io: &mut BmffReader<'_>,
    m: &mut M4bInspection,
    b: BmffBox,
    name: &str,
    cover: bool,
) -> Result<()> {
    let mut header = [0u8; 8];
    io.header(b, &mut header)?;
    if header[0] != 0 {
        return Err(Error::format("Unsupported ISO-BMFF data version"));
    }
    let kind = be32(&header[..4]) & 0x00ff_ffff;
    let length = b.end - b.data - 8;
    if cover && (m.cover.is_some() || (kind != 13 && kind != 14)) {
        return Ok(());
    }
    let limit = if cover {
        MAX_COVER_BYTES
    } else {
        MAX_TEXT_BYTES as u64
    };
    if length > limit {
        return Err(Error::limit("ISO-BMFF metadata payload exceeds budget"));
    }
    let mut bytes = vec![0u8; length as usize];
    io.read(b.data + 8, &mut bytes)?;
    if cover {
        if (kind == 13 && (bytes.len() < 3 || &bytes[..3] != b"\xff\xd8\xff"))
            || (kind == 14 && (bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n"))
        {
            return Err(Error::format(
                "ISO-BMFF cover signature differs from data type",
            ));
        }
        m.cover = Some(M4bCover {
            data: bytes,
            media_type: if kind == 13 {
                "image/jpeg"
            } else {
                "image/png"
            },
        });
        return Ok(());
    }
    let value = decode_string_value(&bytes, kind)?;
    let add_bytes = value.len() + name.len() + 2;
    if m.metadata.len() == MAX_METADATA_COUNT || add_bytes > MAX_METADATA_TEXT_BUDGET - m.text_bytes
    {
        return Err(Error::limit(
            "ISO-BMFF metadata exceeds 256 values or 1 MiB text",
        ));
    }
    m.text_bytes += add_bytes;
    m.metadata.push(MetadataEntry {
        key: name.to_owned(),
        value,
    });
    Ok(())
}

fn read_meta_box(io: &mut BmffReader<'_>, m: &mut M4bInspection, b: BmffBox) -> Result<()> {
    let mut header = [0u8; 8];
    io.header(b, &mut header[..4])?;
    if be32(&header[..4]) != 0 {
        return Err(Error::format("Unsupported ISO-BMFF meta version/flags"));
    }
    let children = BmffBox {
        data: b.data + 4,
        end: b.end,
        kind: b.kind,
    };
    let Some(items) = io.child_opt(children, box_type(b'i', b'l', b's', b't'))? else {
        return Ok(());
    };
    let keys_table = io.child_opt(children, box_type(b'k', b'e', b'y', b's'))?;
    let keys = if let Some(tb) = keys_table {
        read_metadata_keys(io, tb)?
    } else {
        Vec::new()
    };

    let mut at = items.data;
    while at < items.end {
        let item = io.box_at(at, items.end)?;
        at = item.end;
        let cover = item.kind == box_type(b'c', b'o', b'v', b'r');
        let std_key = standard_ilst_key(item.kind);
        let (owned_key, named) = if item.kind == box_type(b'-', b'-', b'-', b'-') {
            (Some(read_freeform_key(io, item)?), 1u8)
        } else if keys_table.is_some() && std_key.is_none() && !cover {
            let idx = item.kind as usize;
            if idx == 0 || idx > keys.len() {
                return Err(Error::format("Metadata key index exceeds keys table"));
            }
            (keys[idx - 1].clone(), 1u8)
        } else if std_key.is_none() && !cover {
            let mut key = String::from("ilst:");
            push_key_part(&mut key, &item.kind.to_be_bytes());
            (Some(key), 2u8)
        } else {
            (None, 0u8)
        };
        let key_ref = owned_key.as_deref().or(std_key);
        let Some(name) = key_ref.or(if cover { Some("") } else { None }) else {
            continue;
        };

        let mut next = item.data;
        while next < item.end {
            let data_box = io.box_at(next, item.end)?;
            next = data_box.end;
            if data_box.kind != box_type(b'd', b'a', b't', b'a') {
                continue;
            }
            if named != 0 {
                io.header(data_box, &mut header)?;
                if header[0] != 0 {
                    return Err(Error::format("Unsupported metadata data version"));
                }
                let ty = be32(&header[..4]);
                if ty > 2 || (named == 2 && ty == 0) {
                    continue;
                }
            }
            read_metadata_value(io, m, data_box, name, cover)?;
        }
    }
    Ok(())
}

fn read_chpl(io: &mut BmffReader<'_>, m: &mut M4bInspection, b: BmffBox) -> Result<()> {
    let mut header = [0u8; 9];
    io.header(b, &mut header[..5])?;
    if header[0] > 1 || header[1] != 0 || header[2] != 0 || header[3] != 0 {
        return Err(Error::format("Unsupported Nero chapter version/flags"));
    }
    let mut at = b.data + 4;
    let count = if header[0] != 0 {
        io.header(b, &mut header[..9])?;
        at += 4;
        header[8] as usize
    } else {
        header[4] as usize
    };
    at += 1;

    m.chapters = Vec::with_capacity(count);
    for i in 0..count {
        if b.end - at < 9 {
            return Err(Error::format("Truncated Nero chapter entry"));
        }
        io.read(at, &mut header)?;
        at += 9;
        let timestamp = be64(&header[..8]);
        let len = header[8] as usize;
        if (len as u64) > b.end - at {
            return Err(Error::format("Truncated Nero chapter title"));
        }
        let mut raw = vec![0u8; len];
        io.read(at, &mut raw)?;
        at += len as u64;
        let title = decode_string_value(&raw, 1)?;
        let start_ms = timestamp / 10_000;
        if (i > 0 && start_ms <= m.chapters[i - 1].start_ms)
            || (m.duration_ms != u64::MAX && start_ms >= m.duration_ms)
        {
            return Err(Error::format(
                "Nero chapter times must increase within millisecond duration",
            ));
        }
        if i > 0 {
            m.chapters[i - 1].end_ms = start_ms;
        }
        m.chapters.push(AudioChapter {
            id: format!("chpl-{timestamp:016x}"),
            title,
            parent: None,
            start_ms,
            end_ms: m.duration_ms,
        });
    }
    if at != b.end {
        return Err(Error::format("Trailing Nero chapter data"));
    }
    Ok(())
}

fn to_milliseconds(time: u64, scale: u32) -> Result<u64> {
    let sc = u64::from(scale);
    let whole = time / sc;
    let frac = time % sc;
    let base = whole
        .checked_mul(1_000)
        .ok_or_else(|| Error::limit("ISO-BMFF millisecond time overflows"))?;
    let rem_ms = frac
        .checked_mul(1_000)
        .ok_or_else(|| Error::limit("ISO-BMFF millisecond time overflows"))?
        / sc;
    base.checked_add(rem_ms)
        .ok_or_else(|| Error::limit("ISO-BMFF millisecond time overflows"))
}

fn chapter_time(leading: u64, movie_scale: u32, delta: u64, media_scale: u32) -> Result<u64> {
    let a = to_milliseconds(leading, movie_scale)?;
    let b = to_milliseconds(delta, media_scale)?;
    let ms = u128::from(movie_scale);
    let md = u128::from(media_scale);
    let ra = (u128::from(leading % ms as u64) * 1_000) % ms;
    let rb = (u128::from(delta % md as u64) * 1_000) % md;
    let carry = u64::from(ra * md >= (md - rb) * ms);
    a.checked_add(b)
        .and_then(|v| v.checked_add(carry))
        .ok_or_else(|| Error::limit("QuickTime chapter time overflows"))
}

#[derive(Default)]
struct ChapterEdit {
    start: u64,
    leading: u64,
    duration: u64,
    present: bool,
}

fn read_chapter_edits(io: &mut BmffReader<'_>, track: BmffBox) -> Result<ChapterEdit> {
    let mut edit = ChapterEdit::default();
    let Some(edts) = io.child_opt(track, box_type(b'e', b'd', b't', b's'))? else {
        return Ok(edit);
    };
    let list = io.child_req(edts, box_type(b'e', b'l', b's', b't'))?;
    let mut b = [0u8; 20];
    io.header(list, &mut b[..8])?;
    if b[0] > 1 || b[1] != 0 || b[2] != 0 || b[3] != 0 {
        return Err(Error::format("Unsupported chapter edit-list version/flags"));
    }
    let width = if b[0] != 0 { 20usize } else { 12usize };
    let count = be32(&b[4..8]);
    if count > 64 {
        return Err(Error::limit("Chapter edit list exceeds 64 entries"));
    }
    if count == 0 || u64::from(count) * (width as u64) != list.end - list.data - 8 {
        return Err(Error::format("Invalid chapter edit list"));
    }
    for i in 0..count {
        io.read(
            list.data + 8 + u64::from(i) * (width as u64),
            &mut b[..width],
        )?;
        let (duration, time, rate) = if width == 20 {
            (be64(&b[0..8]), be64(&b[8..16]), be32(&b[16..20]))
        } else {
            (
                u64::from(be32(&b[0..4])),
                u64::from(be32(&b[4..8])),
                be32(&b[8..12]),
            )
        };
        if rate != 65_536 {
            return Err(Error::format("Chapter edit rate must be one"));
        }
        let empty_sentinel = if width == 20 {
            u64::MAX
        } else {
            u64::from(u32::MAX)
        };
        let signed_max = if width == 20 {
            i64::MAX as u64
        } else {
            i32::MAX as u64
        };
        if time == empty_sentinel {
            if edit.present || duration > u64::MAX - edit.leading {
                return Err(Error::format(
                    "Only leading empty chapter edits are supported",
                ));
            }
            edit.leading += duration;
        } else {
            if edit.present || time > signed_max {
                return Err(Error::format("Only one forward chapter edit is supported"));
            }
            edit.present = true;
            edit.start = time;
            edit.duration = duration;
        }
    }
    if !edit.present {
        return Err(Error::format("Chapter edit list has no media segment"));
    }
    Ok(edit)
}

fn read_chapter_track(
    io: &mut BmffReader<'_>,
    m: &mut M4bInspection,
    track: BmffBox,
    id: u32,
    media: &[BmffBox],
    movie_scale: u32,
) -> Result<()> {
    let mdia = io.child_req(track, box_type(b'm', b'd', b'i', b'a'))?;
    let hdlr = io.child_req(mdia, box_type(b'h', b'd', b'l', b'r'))?;
    let mut b = [0u8; 32];
    io.header(hdlr, &mut b[..12])?;
    let hdlr_type = be32(&b[8..12]);
    if be32(&b[0..4]) != 0
        || (hdlr_type != box_type(b't', b'e', b'x', b't')
            && hdlr_type != box_type(b's', b'b', b't', b'l'))
    {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }
    let mdhd = io.child_req(mdia, box_type(b'm', b'd', b'h', b'd'))?;
    let (version, scale, duration) = io.time(mdhd)?;
    let minf = io.child_req(mdia, box_type(b'm', b'i', b'n', b'f'))?;
    let dinf = io.child_req(minf, box_type(b'd', b'i', b'n', b'f'))?;
    let dref = io.child_req(dinf, box_type(b'd', b'r', b'e', b'f'))?;
    io.header(dref, &mut b[..8])?;
    if be32(&b[..4]) != 0 || be32(&b[4..8]) != 1 {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }
    let dref_entry = io.box_at(dref.data + 8, dref.end)?;
    io.header(dref_entry, &mut b[..4])?;
    if dref_entry.kind != box_type(b'u', b'r', b'l', b' ')
        || dref_entry.end != dref.end
        || be32(&b[..4]) != 1
    {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }

    let stbl = io.child_req(minf, box_type(b's', b't', b'b', b'l'))?;
    let stsd = io.child_req(stbl, box_type(b's', b't', b's', b'd'))?;
    io.header(stsd, &mut b[..8])?;
    if be32(&b[..4]) != 0 || be32(&b[4..8]) != 1 {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }
    let stsd_entry = io.box_at(stsd.data + 8, stsd.end)?;
    let min_len = if stsd_entry.kind == box_type(b't', b'e', b'x', b't') {
        43
    } else if stsd_entry.kind == box_type(b't', b'x', b'3', b'g') {
        38
    } else {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    };
    io.header(stsd_entry, &mut b[..8])?;
    if stsd_entry.end != stsd.end
        || b[..6] != [0; 6]
        || be16(&b[6..8]) != 1
        || stsd_entry.end - stsd_entry.data < min_len
    {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }

    let stts_box = io.child_req(stbl, box_type(b's', b't', b't', b's'))?;
    let times = io.table_box(stts_box, 8, true)?;
    let stsc_box = io.child_req(stbl, box_type(b's', b't', b's', b'c'))?;
    let sc = io.table_box(stsc_box, 12, true)?;
    let stsz = io.child_opt(stbl, box_type(b's', b't', b's', b'z'))?;
    let stz2 = io.child_opt(stbl, box_type(b's', b't', b'z', b'2'))?;
    if stsz.is_some() == stz2.is_some() {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }
    let sizes = io.size_box(stsz.or(stz2).unwrap())?;
    if sizes.count > 4_096 {
        return Err(Error::limit("QuickTime chapters exceed 4096 samples"));
    }
    let stco = io.child_opt(stbl, box_type(b's', b't', b'c', b'o'))?;
    let co64 = io.child_opt(stbl, box_type(b'c', b'o', b'6', b'4'))?;
    if stco.is_some() == co64.is_some() {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }
    let chunk_width = if stco.is_some() { 4 } else { 8 };
    let chunks = io.table_box(stco.or(co64).unwrap(), chunk_width, true)?;
    io.validate_sc(sizes, chunks, sc)?;
    if io
        .child_opt(stbl, box_type(b'c', b't', b't', b's'))?
        .is_some()
    {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }

    let edit = read_chapter_edits(io, track)?;
    let window = if edit.present {
        if movie_scale == 0 {
            return Err(Error::format(
                "Invalid or unsupported QuickTime chapter track",
            ));
        }
        let sum = edit
            .leading
            .checked_add(edit.duration)
            .ok_or_else(|| Error::limit("QuickTime chapter edit time overflows"))?;
        to_milliseconds(sum, movie_scale)?
    } else {
        u64::MAX
    };

    let mut starts = vec![0u64; sizes.count as usize + 1];
    let mut j = 0usize;
    let mut total = 0u64;
    for i in 0..times.count {
        io.read(times.at + u64::from(i) * 8, &mut b[..8])?;
        let count = be32(&b[..4]);
        let delta = be32(&b[4..8]);
        if count == 0 || delta == 0 || count > sizes.count - j as u32 {
            return Err(Error::format(
                "Invalid or unsupported QuickTime chapter track",
            ));
        }
        for _ in 0..count {
            starts[j] = total;
            j += 1;
            total = total.saturating_add(u64::from(delta));
        }
    }
    starts[j] = total;
    let unknown_dur = if version != 0 {
        u64::MAX
    } else {
        u64::from(u32::MAX)
    };
    if j != sizes.count as usize || (duration != unknown_dur && duration != total) {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }
    if edit.present && edit.start >= total {
        return Err(Error::format(
            "Invalid or unsupported QuickTime chapter track",
        ));
    }
    let mut final_end = chapter_time(
        edit.leading,
        if edit.present { movie_scale } else { 1 },
        total - edit.start,
        scale,
    )?;
    if edit.present && final_end > window {
        final_end = window;
    }
    if m.duration_ms < final_end {
        final_end = m.duration_ms;
    }

    let mut sc_index = 0u32;
    let mut chunk_index = 0u32;
    let mut in_chunk = 0u32;
    let mut current = io.sc_entry(sc, 0)?;
    let mut next = if sc.count > 1 {
        io.sc_entry(sc, 1)?
    } else {
        [0; 3]
    };
    let mut offset = io.chunk_offset(chunks, 0)?;
    let mut sample_buf = vec![0u8; 65_536];

    for i in 0..sizes.count {
        let size = io.sample_size(sizes, i)?;
        let in_mdat = media
            .iter()
            .any(|mb| offset >= mb.data && offset <= mb.end && u64::from(size) <= mb.end - offset);
        if !in_mdat || size < 2 {
            return Err(Error::format(
                "Invalid or unsupported QuickTime chapter track",
            ));
        }
        let tail = offset + u64::from(size);
        let idx = i as usize;
        if starts[idx + 1] > edit.start {
            let delta = starts[idx].saturating_sub(edit.start);
            let time = chapter_time(
                edit.leading,
                if edit.present { movie_scale } else { 1 },
                delta,
                scale,
            )?;
            if time < final_end {
                io.read(offset, &mut sample_buf[..size as usize])?;
                let length = be16(&sample_buf[..2]) as usize;
                if length > (size as usize) - 2 {
                    return Err(Error::format(
                        "Invalid or unsupported QuickTime chapter track",
                    ));
                }
                let mut mod_at = offset + 2 + length as u64;
                while mod_at < tail {
                    let mod_box = io.box_at(mod_at, tail)?;
                    mod_at = mod_box.end;
                }
                let text_slice = &mut sample_buf[2..2 + length];
                if text_slice.len() >= 2 && text_slice[0] == 0xff && text_slice[1] == 0xfe {
                    if (text_slice.len() & 1) != 0 {
                        return Err(Error::encoding("Odd UTF-16LE chapter text"));
                    }
                    for pair in text_slice.as_chunks_mut::<2>().0 {
                        pair.swap(0, 1);
                    }
                }
                let kind =
                    if text_slice.len() >= 2 && text_slice[0] == 0xfe && text_slice[1] == 0xff {
                        2
                    } else {
                        1
                    };
                let title = decode_string_value(text_slice, kind)?;
                if title.len() + 1 > MAX_METADATA_TEXT_BUDGET - m.text_bytes {
                    return Err(Error::limit("QuickTime chapter text exceeds 1 MiB"));
                }
                m.text_bytes += title.len() + 1;
                if let Some(prev) = m.chapters.last_mut() {
                    if time <= prev.start_ms {
                        return Err(Error::format(
                            "Invalid or unsupported QuickTime chapter track",
                        ));
                    }
                    prev.end_ms = time;
                }
                m.chapters.push(AudioChapter {
                    id: format!("qt-{id:08x}-{:016x}", starts[idx]),
                    title,
                    parent: None,
                    start_ms: time,
                    end_ms: final_end,
                });
            }
        }
        offset = tail;
        in_chunk += 1;
        if i + 1 < sizes.count && in_chunk == current[1] {
            in_chunk = 0;
            chunk_index += 1;
            if sc_index + 1 < sc.count && next[0] == chunk_index + 1 {
                sc_index += 1;
                current = next;
                if sc_index + 1 < sc.count {
                    next = io.sc_entry(sc, sc_index + 1)?;
                }
            }
            offset = io.chunk_offset(chunks, chunk_index)?;
        }
    }
    Ok(())
}

fn read_quicktime_chapters(
    io: &mut BmffReader<'_>,
    m: &mut M4bInspection,
    moov: BmffBox,
    media: &[BmffBox],
    movie_scale: u32,
) -> Result<()> {
    let mut tracks = Vec::new();
    let mut refs = Vec::new();
    let mut at = moov.data;
    while at < moov.end {
        let b = io.box_at(at, moov.end)?;
        at = b.end;
        if b.kind != box_type(b't', b'r', b'a', b'k') {
            continue;
        }
        if tracks.len() == 256 {
            return Err(Error::limit("QuickTime inspection exceeds 256 tracks"));
        }
        tracks.push(b);
        if let Some(tref) = io.child_opt(b, box_type(b't', b'r', b'e', b'f'))?
            && let Some(chap) = io.child_opt(tref, box_type(b'c', b'h', b'a', b'p'))?
        {
            if (chap.end - chap.data) % 4 != 0 {
                return Err(Error::format("Invalid QuickTime chapter references"));
            }
            let n = (chap.end - chap.data) / 4;
            if n > (256 - refs.len()) as u64 {
                return Err(Error::limit(
                    "QuickTime inspection exceeds 256 chapter references",
                ));
            }
            let mut next = chap.data;
            let mut buf = [0u8; 4];
            while next < chap.end {
                io.read(next, &mut buf)?;
                refs.push(be32(&buf));
                next += 4;
            }
        }
    }
    if refs.is_empty() {
        return Ok(());
    }
    let mut ids = Vec::with_capacity(tracks.len());
    let mut buf = [0u8; 24];
    for &track in &tracks {
        let tkhd = io.child_req(track, box_type(b't', b'k', b'h', b'd'))?;
        io.header(tkhd, &mut buf[..4])?;
        if buf[0] > 1 {
            return Err(Error::format("Unsupported QuickTime track header"));
        }
        let id_off = if buf[0] != 0 { 20 } else { 12 };
        io.header(tkhd, &mut buf[..id_off + 4])?;
        let id = be32(&buf[id_off..id_off + 4]);
        if id == 0 {
            return Err(Error::format("Zero QuickTime track ID"));
        }
        if ids.contains(&id) {
            return Err(Error::format("Duplicate QuickTime track ID"));
        }
        ids.push(id);
    }
    for (i, &id) in ids.iter().enumerate() {
        if id == refs[0] {
            return read_chapter_track(io, m, tracks[i], id, media, movie_scale);
        }
    }
    Err(Error::format("Missing referenced QuickTime chapter track"))
}

impl M4bInspection {
    /// Inspect an ISO-BMFF file on disk (`exr_m4b_inspect`).
    pub fn inspect(path: impl AsRef<Path>, control: Option<&Control<'_>>) -> Result<Self> {
        let source = FileSource::open_with_limit(path, i64::MAX as u64)?;
        Self::inspect_source(&source, control)
    }

    /// Inspect a borrowed [`ByteSource`] without taking ownership
    /// (`exr_m4b_inspect_source`).
    pub fn inspect_source(source: &dyn ByteSource, control: Option<&Control<'_>>) -> Result<Self> {
        if source.size() < 8 {
            return Err(Error::argument("Invalid ISO-BMFF inspection source"));
        }
        let mut io = BmffReader::new(source, control, MAX_INSPECT_READ_BYTES);
        let mut m = Self {
            duration_ms: u64::MAX,
            metadata: Vec::new(),
            text_bytes: 0,
            chapters: Vec::new(),
            cover: None,
        };
        let mut at = 0u64;
        let mut ftyp = 0u32;
        let mut moov: Option<BmffBox> = None;
        let mut media = Vec::new();
        while at < source.size() {
            let b = io.box_at(at, source.size())?;
            if b.kind == box_type(b'f', b't', b'y', b'p') {
                if ftyp > 0 || b.end - b.data < 8 {
                    return Err(Error::format("Invalid ISO-BMFF file type"));
                }
                ftyp += 1;
            } else if b.kind == box_type(b'm', b'o', b'o', b'v') {
                if moov.is_some() {
                    return Err(Error::format("Duplicate ISO-BMFF movie"));
                }
                moov = Some(b);
            } else if b.kind == box_type(b'm', b'd', b'a', b't') {
                if media.len() == 256 {
                    return Err(Error::limit("ISO-BMFF inspection exceeds 256 media boxes"));
                }
                media.push(b);
            }
            at = b.end;
        }
        let Some(moov) = moov else {
            return Err(Error::format("ISO-BMFF metadata requires ftyp and moov"));
        };
        if ftyp == 0 {
            return Err(Error::format("ISO-BMFF metadata requires ftyp and moov"));
        }

        let mut scale = 0u32;
        if let Some(mvhd) = io.child_opt(moov, box_type(b'm', b'v', b'h', b'd'))? {
            let (ver, sc, dur) = io.time(mvhd)?;
            scale = sc;
            let sentinel = if ver != 0 {
                u64::MAX
            } else {
                u64::from(u32::MAX)
            };
            if dur != sentinel {
                m.duration_ms = to_milliseconds(dur, scale)?;
            }
        }
        if let Some(meta) = io.child_opt(moov, box_type(b'm', b'e', b't', b'a'))? {
            read_meta_box(&mut io, &mut m, meta)?;
        }
        let mut chpl = None;
        if let Some(udta) = io.child_opt(moov, box_type(b'u', b'd', b't', b'a'))? {
            if let Some(meta) = io.child_opt(udta, box_type(b'm', b'e', b't', b'a'))? {
                read_meta_box(&mut io, &mut m, meta)?;
            }
            chpl = io.child_opt(udta, box_type(b'c', b'h', b'p', b'l'))?;
        }
        if let Some(chpl_box) = chpl {
            read_chpl(&mut io, &mut m, chpl_box)?;
        }
        if m.chapters.is_empty() {
            read_quicktime_chapters(&mut io, &mut m, moov, &media, scale)?;
        }
        poll_control(control, Stage::Read, io.bytes, source.size())?;
        Ok(m)
    }

    /// Container duration in milliseconds, or `u64::MAX` when unknown
    /// (`exr_m4b_inspection_duration`).
    pub fn duration(&self) -> u64 {
        self.duration_ms
    }

    /// Parsed metadata entries (`exr_m4b_inspection_metadata`).
    pub fn metadata(&self) -> &[MetadataEntry] {
        &self.metadata
    }

    /// Parsed Nero `chpl` or QuickTime text chapters
    /// (`exr_m4b_inspection_chapters`).
    pub fn chapters(&self) -> &[AudioChapter] {
        &self.chapters
    }

    /// Embedded JPEG or PNG cover art, if present (`exr_m4b_inspection_cover`).
    pub fn cover(&self) -> Option<&M4bCover> {
        self.cover.as_ref()
    }
}
