// SPDX-License-Identifier: MIT

//! KF8/AZW3 reconstruction, INDX/TAGX/IDXT/ORDT/CNCX index tables,
//! FDST flows, `kindle:pos:` and `kindle:flow:`/`kindle:embed:` rewriting,
//! FONT unpacking, cover embedding, and MOBI/KF8 NCX navigation mirroring `src/kf8.c`.

use exreader_core::document::{
    Chapter, Document, MAX_CHAPTERS, MAX_RESOURCE_BYTES, MAX_RESOURCES, NodeKind, Resource,
    local_name,
};
use exreader_core::error::{Error, Limits, Result};
use exreader_core::text::{
    is_valid_xml_text, parse_decimal_prefix, uri_decode, uri_path, xml_escape,
};
use flate2::read::ZlibDecoder;

use std::fmt::Write as _;
use std::io::Read;

use crate::export::serialize_xml_node;
use crate::huff::{be16, be32};
use crate::xml::{parse_xml_chapter, parse_xml_memory_tree};

mod index;
pub use index::Kf8Index;

const MAX_NAV_ENTRIES: usize = 10_000;
const MAX_FONT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Default)]
struct BookEntry {
    label: u32,
    fragments: u32,
    start: u32,
    length: u32,
    file: u32,
    present: u32,
}

#[derive(Clone, Copy)]
struct NavEntry {
    title: u32,
    level: u32,
    parent: u32,
    first: u32,
    last: u32,
    fid: u32,
    offset: u32,
    present: u32,
}

impl Default for NavEntry {
    fn default() -> Self {
        Self {
            title: 0,
            level: 0,
            parent: u32::MAX,
            first: u32::MAX,
            last: u32::MAX,
            fid: 0,
            offset: 0,
            present: 0,
        }
    }
}

#[derive(Clone, Default)]
struct GuideEntry {
    kind: Vec<u8>,
    title: u32,
    fid: u32,
    offset: u32,
    present: u32,
}

enum IndexItem {
    Book(BookEntry),
    Nav(NavEntry),
    Guide(GuideEntry),
}

impl IndexItem {
    fn as_book(&self) -> &BookEntry {
        match self {
            Self::Book(v) => v,
            _ => unreachable!("expected book entry"),
        }
    }

    fn as_nav(&self) -> &NavEntry {
        match self {
            Self::Nav(v) => v,
            _ => unreachable!("expected nav entry"),
        }
    }

    fn as_guide(&self) -> &GuideEntry {
        match self {
            Self::Guide(v) => v,
            _ => unreachable!("expected guide entry"),
        }
    }
}

#[derive(Clone, Copy)]
struct TagDef {
    tag: u8,
    width: u8,
    mask: u8,
    end: u8,
}

struct OrdtMap {
    bytes: [u8; 256],
    count: usize,
    start: [usize; 2],
    end: [usize; 2],
}

impl Default for OrdtMap {
    fn default() -> Self {
        Self {
            bytes: [0u8; 256],
            count: 0,
            start: [0; 2],
            end: [0; 2],
        }
    }
}

struct CncxString<'a> {
    key: u32,
    text: &'a str,
}

fn read_vwi(s: &[u8], end: usize, at: &mut usize) -> Option<u32> {
    let mut value = 0u32;
    for _ in 0..5 {
        if *at >= end {
            return None;
        }
        let b = s[*at];
        *at += 1;
        if value > (u32::MAX >> 7) {
            return None;
        }
        value = (value << 7) | u32::from(b & 127);
        if (b & 128) != 0 {
            return Some(value);
        }
    }
    None
}

fn is_indx_header(r: &[u8]) -> bool {
    r.len() >= 192
        && &r[0..4] == b"INDX"
        && (be32(r, 4) as usize) >= 192
        && (be32(r, 4) as usize) <= r.len()
}

fn read_ordt(r: &[u8], inherited: bool) -> Option<OrdtMap> {
    let mut out = OrdtMap::default();
    if be32(r, 164) == 0 && be32(r, 168) == 0 {
        return (be32(r, 28) != 65_002 || inherited).then_some(out);
    }
    let count = be32(r, 168) as usize;
    if be32(r, 164) != 1 || count == 0 || count > 256 {
        return None;
    }
    out.count = count;
    for i in 0..2 {
        let start = be32(r, 172 + i * 4) as usize;
        let len = 4 + count * (i + 1);
        if start < 192
            || start > r.len()
            || len > r.len() - start
            || &r[start..start + 4] != b"ORDT"
        {
            return None;
        }
        out.start[i] = start;
        out.end[i] = start + len;
    }
    if out.start[0] < out.end[1] && out.start[1] < out.end[0] {
        return None;
    }
    for i in 0..count {
        let value = be16(r, out.start[1] + 4 + i * 2);
        if value > 255 {
            return None;
        }
        out.bytes[i] = value as u8;
    }
    Some(out)
}

fn parse_decimal_u32(s: &[u8]) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut value = 0u32;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(value)
}

fn decode_entry(
    s: &[u8],
    tags: &[TagDef],
    controls: usize,
    kind: u8,
    label: &[u8],
) -> Option<IndexItem> {
    if s.is_empty() || usize::from(s[0]) + 1 > s.len() {
        return None;
    }
    let mut book = BookEntry::default();
    let mut nav = NavEntry::default();
    let mut guide = GuideEntry::default();
    if kind == 1 {
        book.label = parse_decimal_u32(label)?;
    }
    if kind == 3 {
        guide.kind = label.to_vec();
    }
    let at_ctrl = usize::from(s[0]) + 1;
    if controls > s.len() - at_ctrl {
        return None;
    }
    let mut counts = [0u32; 64];
    let mut byte_mode = [false; 64];
    let mut seen = [0u32; 256];
    let mut control = 0usize;
    let mut j = at_ctrl + controls;
    // Byte-length prefixes precede ALL value payloads, even for later tags.
    for (i, t) in tags.iter().enumerate() {
        if t.end != 0 {
            control += 1;
            continue;
        }
        if control >= controls {
            return None;
        }
        let mut mask = u32::from(t.mask);
        let mut value = u32::from(s[at_ctrl + control] & t.mask);
        if value == 0 {
            continue;
        }
        if seen[usize::from(t.tag)] != 0 {
            return None;
        }
        seen[usize::from(t.tag)] += 1;
        if value == mask && (mask & (mask - 1)) != 0 {
            byte_mode[i] = true;
            counts[i] = read_vwi(s, s.len(), &mut j)?;
        } else {
            while (mask & 1) == 0 {
                mask >>= 1;
                value >>= 1;
            }
            counts[i] = value * u32::from(t.width);
        }
    }
    let mut at = j;
    for (i, t) in tags.iter().enumerate() {
        if counts[i] == 0 {
            continue;
        }
        let end = if byte_mode[i] {
            let cnt = counts[i] as usize;
            if cnt > s.len() - at {
                return None;
            }
            at + cnt
        } else {
            s.len()
        };
        let cycle = if kind == 0 && t.tag == 1 {
            1usize
        } else if kind == 0 && t.tag == 6 {
            2usize
        } else {
            0usize
        };
        let mut values = [0u32; 2];
        let mut n = 0usize;
        let mut repeated = true;
        while if byte_mode[i] {
            at < end
        } else {
            n < counts[i] as usize
        } {
            let val = read_vwi(s, end, &mut at)?;
            if n < 2 {
                values[n] = val;
            }
            if cycle != 0 && n >= cycle && val != values[n % cycle] {
                repeated = false;
            }
            n += 1;
        }
        if !n.is_multiple_of(usize::from(t.width)) {
            return None;
        }
        if kind == 3 {
            if t.tag == 1 {
                if n != 1 {
                    return None;
                }
                guide.title = values[0];
                guide.present |= 1;
            } else if t.tag == 3 || t.tag == 6 {
                if n == 0
                    || n > 2
                    || (t.tag == 3 && n != 1)
                    || ((guide.present & 2) != 0 && guide.fid != values[0])
                {
                    return None;
                }
                guide.fid = values[0];
                if t.tag == 6 {
                    guide.offset = if n == 2 { values[1] } else { 0 };
                }
                guide.present |= 2;
            }
            continue;
        }
        if kind == 2 || kind == 4 {
            if kind == 4 && t.tag == 1 {
                if n != 1 {
                    return None;
                }
                nav.fid = values[0];
                nav.present |= 32;
            } else if t.tag == 6 {
                if n != 2 {
                    return None;
                }
                nav.fid = values[0];
                nav.offset = values[1];
                nav.present |= 32;
            } else {
                match t.tag {
                    3 => {
                        if n != 1 {
                            return None;
                        }
                        nav.title = values[0];
                        nav.present |= 1;
                    }
                    4 => {
                        if n != 1 {
                            return None;
                        }
                        nav.level = values[0];
                        nav.present |= 2;
                    }
                    21 => {
                        if n != 1 {
                            return None;
                        }
                        nav.parent = values[0];
                        nav.present |= 4;
                    }
                    22 => {
                        if n != 1 {
                            return None;
                        }
                        nav.first = values[0];
                        nav.present |= 8;
                    }
                    23 => {
                        if n != 1 {
                            return None;
                        }
                        nav.last = values[0];
                        nav.present |= 16;
                    }
                    _ => {}
                }
            }
            continue;
        }
        match t.tag {
            1 if kind == 0 => {
                if n == 0 || !repeated {
                    return None;
                }
                book.fragments = values[0];
                book.present |= 1;
            }
            3 if kind == 1 => {
                if n != 1 {
                    return None;
                }
                book.file = values[0];
                book.present |= 2;
            }
            4 if kind == 1 => {
                if n != 1 {
                    return None;
                }
                book.present |= 4;
            }
            6 => {
                if kind == 0 {
                    if n < 2 || !n.is_multiple_of(2) || !repeated {
                        return None;
                    }
                } else if n != 2 {
                    return None;
                }
                book.start = values[0];
                book.length = values[1];
                book.present |= 8;
            }
            _ => {}
        }
    }
    if s[at..].iter().any(|&b| b != 0) {
        return None;
    }
    match kind {
        3 => ((guide.present & 3) == 3).then_some(IndexItem::Guide(guide)),
        2 => ((nav.present & 0x23) == 0x23).then_some(IndexItem::Nav(nav)),
        4 => ((nav.present & 0x21) == 0x21).then_some(IndexItem::Nav(nav)),
        1 => ((book.present & 0x0e) == 0x0e).then_some(IndexItem::Book(book)),
        _ => ((book.present & 0x09) == 0x09).then_some(IndexItem::Book(book)),
    }
}

fn read_index(records: &[&[u8]], first: usize, kind: u8) -> Result<Vec<IndexItem>> {
    let bad = || Error::format("Invalid or unsupported KF8 INDX/TAGX table");
    if first >= records.len() || !is_indx_header(records[first]) {
        return Err(bad());
    }
    let root = records[first];
    let pos = be32(root, 4) as usize;
    let sections = be32(root, 24) as usize;
    let strings_count = be32(root, 52) as usize;
    let mapping = read_ordt(root, false).ok_or_else(bad)?;
    if sections == 0
        || sections > records.len() - first - 1
        || strings_count > records.len() - first - 1 - sections
        || pos > root.len()
        || root.len() - pos < 12
        || &root[pos..pos + 4] != b"TAGX"
    {
        return Err(bad());
    }
    let len = be32(root, pos + 4) as usize;
    let controls = be32(root, pos + 8) as usize;
    if len < 12
        || len > root.len() - pos
        || !(len - 12).is_multiple_of(4)
        || (len - 12) / 4 > 64
        || controls == 0
        || controls > 32
    {
        return Err(bad());
    }
    let nt = (len - 12) / 4;
    if mapping.count != 0 {
        for i in 0..2 {
            if mapping.start[i] < pos + len && pos < mapping.end[i] {
                return Err(bad());
            }
        }
    }
    let mut tags = Vec::with_capacity(nt);
    let mut masks = [0u8; 32];
    let mut ctrl_idx = 0usize;
    for i in 0..nt {
        let t = &root[pos + 12 + i * 4..pos + 16 + i * 4];
        tags.push(TagDef {
            tag: t[0],
            width: t[1],
            mask: t[2],
            end: t[3],
        });
        if t[3] == 1 {
            ctrl_idx += 1;
            if ctrl_idx > controls {
                return Err(bad());
            }
            continue;
        }
        let mut shifted = t[2];
        if t[3] != 0
            || t[1] == 0
            || shifted == 0
            || ctrl_idx >= controls
            || (masks[ctrl_idx] & shifted) != 0
        {
            return Err(bad());
        }
        masks[ctrl_idx] |= shifted;
        while (shifted & 1) == 0 {
            shifted >>= 1;
        }
        if (shifted & (shifted + 1)) != 0 {
            return Err(bad());
        }
    }

    let limit = if kind >= 2 {
        MAX_NAV_ENTRIES
    } else {
        Limits::MAX_NODES
    };
    let mut items = Vec::new();
    let mut total = 0usize;
    for i in 0..sections {
        let r = records[first + 1 + i];
        if !is_indx_header(r) {
            return Err(bad());
        }
        let local = read_ordt(r, mapping.count != 0).ok_or_else(bad)?;
        if local.count != 0
            && (local.count != mapping.count
                || local.bytes[..local.count] != mapping.bytes[..mapping.count])
        {
            return Err(bad());
        }
        let n = be32(r, 24) as usize;
        let table = be32(r, 20) as usize;
        let mut previous = be32(r, 4) as usize;
        if table < previous
            || table > r.len()
            || r.len() - table < 4
            || &r[table..table + 4] != b"IDXT"
            || n > (r.len() - table - 4) / 2
        {
            return Err(bad());
        }
        if n > limit.saturating_sub(items.len()) {
            return Err(Error::limit("KF8 index entry limit exceeded"));
        }
        for j in 0..n {
            let start = usize::from(be16(r, table + 4 + j * 2));
            let end = if j + 1 < n {
                usize::from(be16(r, table + 6 + j * 2))
            } else {
                table
            };
            if start < previous
                || start >= end
                || end > table
                || usize::from(r[start]) + 1 > end - start
            {
                return Err(bad());
            }
            let raw_label = &r[start + 1..start + 1 + usize::from(r[start])];
            let mut decoded = [0u8; 256];
            let label: &[u8] = if mapping.count != 0 {
                for (k, &b) in raw_label.iter().enumerate() {
                    if usize::from(b) >= mapping.count {
                        return Err(bad());
                    }
                    decoded[k] = mapping.bytes[usize::from(b)];
                }
                &decoded[..raw_label.len()]
            } else {
                raw_label
            };
            let entry =
                decode_entry(&r[start..end], &tags, controls, kind, label).ok_or_else(bad)?;
            items.push(entry);
            previous = end;
        }
        total += n;
    }
    if total != be32(root, 36) as usize {
        return Err(bad());
    }
    Ok(items)
}

fn read_cncx<'a>(records: &[&'a [u8]], first: usize) -> Result<Vec<CncxString<'a>>> {
    let sections = be32(records[first], 24) as usize;
    let strings_count = be32(records[first], 52) as usize;
    if sections > records.len() - first - 1 || strings_count > records.len() - first - 1 - sections
    {
        return Err(Error::format("Invalid or oversized KF8 CNCX strings"));
    }
    let mut out = Vec::new();
    let mut bytes = 0usize;
    for i in 0..strings_count {
        let r = records[first + 1 + sections + i];
        if r.len() > 65_536 {
            return Err(Error::format("Invalid or oversized KF8 CNCX strings"));
        }
        let mut at = 0usize;
        while at < r.len() {
            let start = at;
            if r[at] == 0 {
                if r[at..].iter().any(|&b| b != 0) {
                    return Err(Error::format("Invalid or oversized KF8 CNCX strings"));
                }
                break;
            }
            let length = read_vwi(r, r.len(), &mut at)
                .ok_or_else(|| Error::format("Invalid or oversized KF8 CNCX strings"))?
                as usize;
            if length > r.len() - at {
                return Err(Error::format("Invalid or oversized KF8 CNCX strings"));
            }
            if out.len() >= Limits::MAX_NODES || length > Limits::MAX_TEXT.saturating_sub(bytes) {
                return Err(Error::limit("KF8 CNCX string limit exceeded"));
            }
            let text = std::str::from_utf8(&r[at..at + length])
                .map_err(|_| Error::encoding("KF8 CNCX label is not valid UTF-8"))?;
            if !is_valid_xml_text(text) {
                return Err(Error::encoding("KF8 CNCX label contains invalid XML text"));
            }
            out.push(CncxString {
                key: (i * 65_536 + start) as u32,
                text,
            });
            bytes += length;
            at += length;
        }
    }
    Ok(out)
}

fn find_cncx<'a>(strings: &'a [CncxString<'a>], key: u32) -> Option<&'a str> {
    strings
        .binary_search_by_key(&key, |entry| entry.key)
        .ok()
        .map(|idx| strings[idx].text)
}

/// Add an embedded resource to `doc` with MOBI/KF8 resource limits.
pub(crate) fn add_book_resource(
    doc: &mut Document,
    path: &str,
    media_type: &str,
    data: Vec<u8>,
) -> Result<usize> {
    if doc.resources.len() >= MAX_RESOURCES {
        return Err(Error::limit("Book resource limit exceeded"));
    }
    if data.len() > MAX_RESOURCE_BYTES {
        return Err(Error::limit("Book resource exceeds 32 MiB"));
    }
    let idx = doc.resources.len();
    doc.resources.push(Resource {
        id: path.to_owned(),
        path: path.to_owned(),
        media_type: media_type.to_owned(),
        properties: String::new(),
        data: Some(data),
    });
    Ok(idx)
}

fn parse_base32(s: &str, at: &mut usize) -> Option<u32> {
    let bytes = s.as_bytes();
    let start = *at;
    let mut value = 0u32;
    while *at < bytes.len() {
        let c = bytes[*at];
        let digit = match c {
            b'0'..=b'9' => u32::from(c - b'0'),
            b'A'..=b'V' => u32::from(c - b'A' + 10),
            b'a'..=b'v' => u32::from(c - b'a' + 10),
            _ => break,
        };
        value = value.checked_mul(32)?.checked_add(digit)?;
        *at += 1;
    }
    (*at > start).then_some(value)
}

fn to_base32(mut value: u32) -> String {
    const ALPH: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let mut buf = Vec::new();
    loop {
        buf.push(ALPH[(value & 31) as usize]);
        value >>= 5;
        if value == 0 {
            break;
        }
    }
    buf.reverse();
    String::from_utf8(buf).unwrap_or_default()
}

fn detect_font_type(s: &[u8]) -> Option<&'static str> {
    if s.len() < 4 {
        return None;
    }
    match &s[0..4] {
        b"\0\x01\0\0" | b"true" => Some("font/ttf"),
        b"OTTO" => Some("font/otf"),
        b"ttcf" => Some("font/collection"),
        b"wOFF" => Some("font/woff"),
        b"wOF2" => Some("font/woff2"),
        _ => None,
    }
}

fn detect_image_type(s: &[u8]) -> Option<&'static str> {
    if s.len() >= 8 && &s[0..8] == b"\x89PNG\r\n\x1a\n" {
        Some("image/png")
    } else if s.len() >= 3 && s[0] == 255 && s[1] == 216 && s[2] == 255 {
        Some("image/jpeg")
    } else if s.len() >= 6 && (&s[0..6] == b"GIF87a" || &s[0..6] == b"GIF89a") {
        Some("image/gif")
    } else if s.len() >= 12 && &s[0..4] == b"RIFF" && &s[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

trait AssetSource {
    fn asset(&self, slot: usize) -> Result<Vec<u8>>;
    fn flow(&self, number: usize) -> Result<Vec<u8>>;
}

struct AssetCtx<'a> {
    source: Option<&'a dyn AssetSource>,
    records: &'a [&'a [u8]],
    shared: &'a [&'a [u8]],
    first_image: usize,
    flows: usize,
    total_bytes: usize,
    mapped: Vec<Option<usize>>,
    queue: Vec<usize>,
}

impl<'a> AssetCtx<'a> {
    fn new(
        doc: &Document,
        records: &'a [&'a [u8]],
        shared: &'a [&'a [u8]],
        flows: usize,
    ) -> Result<Self> {
        let total_bytes: usize = doc
            .resources
            .iter()
            .map(|r| r.data.as_ref().map_or(0, Vec::len))
            .sum();
        if total_bytes > Limits::MAX_INPUT as usize {
            return Err(Error::limit("KF8 total resource byte budget exceeded"));
        }
        Ok(Self {
            source: None,
            records,
            shared,
            first_image: be32(records[0], 108) as usize,
            flows,
            total_bytes,
            mapped: vec![None; records.len() + shared.len()],
            queue: Vec::new(),
        })
    }

    fn unpack_font(&self, r: &[u8]) -> Result<(Vec<u8>, &'static str)> {
        if r.len() < 24 {
            return Err(Error::format("Invalid or unsupported KF8 FONT record"));
        }
        let uncomp_size = be32(r, 4) as usize;
        let flags = be32(r, 8);
        let offset = be32(r, 12) as usize;
        let key_len = be32(r, 16) as usize;
        let key_start = be32(r, 20) as usize;
        if uncomp_size == 0 || (flags & !3) != 0 || offset < 24 || offset > r.len() {
            return Err(Error::format("Invalid or unsupported KF8 FONT record"));
        }
        let length = r.len() - offset;
        if uncomp_size > MAX_FONT_BYTES
            || length > MAX_FONT_BYTES
            || uncomp_size > (Limits::MAX_INPUT as usize).saturating_sub(self.total_bytes)
        {
            return Err(Error::limit("KF8 font or total asset byte budget exceeded"));
        }
        if (flags & 2) != 0
            && (key_len == 0
                || key_start < 24
                || key_start > offset
                || key_len > offset - key_start)
        {
            return Err(Error::format("Invalid or unsupported KF8 FONT record"));
        }
        let mut packed = r[offset..].to_vec();
        if (flags & 2) != 0 {
            let limit = packed.len().min(1040);
            for (i, b) in packed[..limit].iter_mut().enumerate() {
                *b ^= r[key_start + (i % key_len)];
            }
        }
        let decoded = if (flags & 1) != 0 {
            let mut decoder = ZlibDecoder::new(packed.as_slice());
            let mut buf = Vec::new();
            let cap = (uncomp_size as u64).saturating_add(1);
            let n = decoder
                .by_ref()
                .take(cap)
                .read_to_end(&mut buf)
                .map_err(|_| Error::format("Invalid or unsupported KF8 FONT record"))?;
            if n != uncomp_size || decoder.total_in() != packed.len() as u64 {
                return Err(Error::format("Invalid or unsupported KF8 FONT record"));
            }
            buf
        } else {
            if packed.len() != uncomp_size {
                return Err(Error::format("Invalid or unsupported KF8 FONT record"));
            }
            packed
        };
        let mime = detect_font_type(&decoded)
            .ok_or_else(|| Error::format("Invalid or unsupported KF8 FONT record"))?;
        Ok((decoded, mime))
    }

    fn embed(&mut self, doc: &mut Document, number: u32) -> Result<usize> {
        if number == 0 {
            return Err(Error::format("KF8 embedded resource index is zero"));
        }
        let num = number as usize;
        let (slot, raw): (usize, &[u8]) = if num <= self.shared.len() {
            (num - 1, self.shared[num - 1])
        } else {
            let own = num - self.shared.len();
            let text_count = usize::from(be16(self.records[0], 8));
            if self.first_image <= text_count
                || self.first_image >= self.records.len()
                || own > self.records.len() - self.first_image
            {
                return Err(Error::format("KF8 embedded resource index is out of range"));
            }
            let rec_idx = self.first_image + own - 1;
            (self.shared.len() + rec_idx, self.records[rec_idx])
        };
        if slot >= self.mapped.len() {
            return Err(Error::format("KF8 embedded resource index is out of range"));
        }
        if let Some(existing) = self.mapped[slot] {
            return Ok(existing);
        }
        let loaded;
        let raw = if let Some(source) = self.source {
            loaded = source.asset(slot)?;
            loaded.as_slice()
        } else {
            raw
        };
        let (bytes, mime): (Vec<u8>, &'static str) = if raw.len() >= 4 && &raw[0..4] == b"FONT" {
            self.unpack_font(raw)?
        } else if let Some(m) = detect_image_type(raw).or_else(|| detect_font_type(raw)) {
            (raw.to_vec(), m)
        } else {
            return Err(Error::format("Unknown KF8 embedded resource signature"));
        };
        if bytes.len() > MAX_FONT_BYTES
            || bytes.len() > (Limits::MAX_INPUT as usize).saturating_sub(self.total_bytes)
        {
            return Err(Error::limit("KF8 asset byte budget exceeded"));
        }
        let size = bytes.len();
        let path = format!("embed{number:05}.bin");
        let idx = add_book_resource(doc, &path, mime, bytes)?;
        self.mapped[slot] = Some(idx);
        self.total_bytes += size;
        Ok(idx)
    }

    fn resolve_uri(&mut self, doc: &mut Document, raw: &str) -> Result<Option<String>> {
        let (mut at, is_flow) = if raw.starts_with("kindle:flow:") {
            (12usize, true)
        } else if raw.starts_with("kindle:embed:") {
            (13usize, false)
        } else {
            return Ok(None);
        };
        let (body, hash_part) = match raw.find('#') {
            Some(pos) => (&raw[..pos], Some(&raw[pos + 1..])),
            None => (raw, None),
        };
        let number = parse_base32(body, &mut at)
            .ok_or_else(|| Error::format("Invalid or unsupported KF8 resource URI"))?;
        let mime = if at < body.len() {
            let rest = &body[at..];
            let Some(m) = rest.strip_prefix("?mime=") else {
                return Err(Error::format("Invalid or unsupported KF8 resource URI"));
            };
            if m.is_empty() || m.len() >= 128 {
                return Err(Error::format("Invalid or unsupported KF8 resource URI"));
            }
            Some(m)
        } else {
            None
        };
        let res_idx = if is_flow {
            let num = number as usize;
            if num == 0 || num >= self.flows {
                return Err(Error::format("Invalid or unsupported KF8 resource URI"));
            }
            let expected = match mime {
                Some("text/css") => "text/css",
                Some("image/svg+xml") => "image/svg+xml",
                _ => return Err(Error::format("Invalid or unsupported KF8 resource URI")),
            };
            let idx = num - 1;
            if doc.resources[idx].media_type == "application/octet-stream" {
                expected.clone_into(&mut doc.resources[idx].media_type);
                self.queue.push(idx);
            } else if doc.resources[idx].media_type != expected {
                return Err(Error::format("Invalid or unsupported KF8 resource URI"));
            }
            idx
        } else {
            self.embed(doc, number)?
        };
        let mut path = doc.resources[res_idx].path.clone();
        if let Some(frag) = hash_part
            && !frag.is_empty()
        {
            let decoded = uri_decode(frag)
                .ok_or_else(|| Error::format("Invalid or unsupported KF8 resource URI"))?;
            let encoded = uri_path(&decoded);
            if encoded.len() > 2046usize.saturating_sub(path.len()) {
                return Err(Error::limit("KF8 resource fragment exceeds URI limit"));
            }
            path.push('#');
            path.push_str(&encoded);
        }
        Ok(Some(path))
    }

    fn rewrite_css(&mut self, doc: &mut Document, css: &str) -> Result<String> {
        let bytes = css.as_bytes();
        let mut out = String::with_capacity(css.len());
        let mut at = 0usize;
        let mut copy = 0usize;
        while at < bytes.len() {
            let b = bytes[at];
            if b == b'/' && at + 1 < bytes.len() && bytes[at + 1] == b'*' {
                at += 2;
                while at + 1 < bytes.len() && !(bytes[at] == b'*' && bytes[at + 1] == b'/') {
                    at += 1;
                }
                at = if at + 1 < bytes.len() {
                    at + 2
                } else {
                    bytes.len()
                };
            } else if b == b'\'' || b == b'"' {
                let quote = b;
                at += 1;
                while at < bytes.len() {
                    if bytes[at] == b'\\' {
                        at += if at + 1 < bytes.len() { 2 } else { 1 };
                        continue;
                    }
                    let ch = bytes[at];
                    at += 1;
                    if ch == quote {
                        break;
                    }
                }
            } else if (b == b'u' || b == b'U')
                && bytes.len() - at >= 4
                && bytes[at + 1].eq_ignore_ascii_case(&b'r')
                && bytes[at + 2].eq_ignore_ascii_case(&b'l')
                && bytes[at + 3] == b'('
                && (at == 0
                    || !(bytes[at - 1].is_ascii_alphanumeric()
                        || bytes[at - 1] == b'_'
                        || bytes[at - 1] == b'-'))
            {
                at += 4;
                while at < bytes.len() && is_css_space(bytes[at]) {
                    at += 1;
                }
                let quote = if at < bytes.len() && (bytes[at] == b'\'' || bytes[at] == b'"') {
                    let q = bytes[at];
                    at += 1;
                    Some(q)
                } else {
                    None
                };
                let start = at;
                while at < bytes.len()
                    && match quote {
                        Some(q) => bytes[at] != q,
                        None => bytes[at] != b')' && !is_css_space(bytes[at]),
                    }
                {
                    if bytes[at] == b'\\' {
                        at += if at + 1 < bytes.len() { 2 } else { 1 };
                    } else {
                        at += 1;
                    }
                }
                let end = at;
                let mut tail = at;
                if let Some(q) = quote {
                    if tail >= bytes.len() || bytes[tail] != q {
                        continue;
                    }
                    tail += 1;
                }
                while tail < bytes.len() && is_css_space(bytes[tail]) {
                    tail += 1;
                }
                if tail >= bytes.len() || bytes[tail] != b')' {
                    continue;
                }
                let target = &css[start..end];
                if let Some(rewritten) = self.resolve_uri(doc, target)? {
                    out.push_str(&css[copy..start]);
                    out.push_str(&rewritten);
                    copy = end;
                }
                at = tail + 1;
            } else if b == b'\\' {
                at += if at + 1 < bytes.len() { 2 } else { 1 };
            } else {
                at += 1;
            }
        }
        out.push_str(&css[copy..]);
        if out.len() > Limits::MAX_INPUT as usize {
            return Err(Error::limit("KF8 rewritten CSS exceeds buffer limit"));
        }
        Ok(out)
    }

    fn rewrite_doc(&mut self, owner: &mut Document, target: &mut Document) -> Result<()> {
        for i in 0..target.nodes.len() {
            let attr_count = target.nodes[i].attributes.len();
            for j in 0..attr_count {
                let key = target.nodes[i].attributes[j].name.clone();
                let val = target.nodes[i].attributes[j].value.clone();
                let local = local_name(&key);
                if matches!(local, "src" | "href" | "poster" | "data") {
                    if let Some(rewritten) = self.resolve_uri(owner, &val)? {
                        target.nodes[i].attributes[j].value = rewritten;
                    }
                } else if local == "style" {
                    let rewritten = self.rewrite_css(owner, &val)?;
                    target.nodes[i].attributes[j].value = rewritten;
                }
            }
            if target.nodes[i].text.is_some()
                && let Some(parent) = target.nodes[i].parent
                && is_style_node_name(target.nodes[parent].name.as_deref())
            {
                let old_text = target.nodes[i].text.clone().unwrap_or_default();
                let rewritten = self.rewrite_css(owner, &old_text)?;
                if rewritten != old_text {
                    target.nodes[i].text = Some(rewritten);
                }
            }
        }
        Ok(())
    }

    fn rewrite_same_doc(&mut self, doc: &mut Document) -> Result<()> {
        for i in 0..doc.nodes.len() {
            let attr_count = doc.nodes[i].attributes.len();
            for j in 0..attr_count {
                let key = doc.nodes[i].attributes[j].name.clone();
                let val = doc.nodes[i].attributes[j].value.clone();
                let local = local_name(&key);
                if matches!(local, "src" | "href" | "poster" | "data") {
                    if let Some(rewritten) = self.resolve_uri(doc, &val)? {
                        doc.nodes[i].attributes[j].value = rewritten;
                    }
                } else if local == "style" {
                    let rewritten = self.rewrite_css(doc, &val)?;
                    doc.nodes[i].attributes[j].value = rewritten;
                }
            }
            if doc.nodes[i].text.is_some()
                && let Some(parent) = doc.nodes[i].parent
                && is_style_node_name(doc.nodes[parent].name.as_deref())
            {
                let old_text = doc.nodes[i].text.clone().unwrap_or_default();
                let rewritten = self.rewrite_css(doc, &old_text)?;
                if rewritten != old_text {
                    doc.nodes[i].text = Some(rewritten);
                }
            }
        }
        Ok(())
    }
}

fn is_css_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c')
}

fn is_style_node_name(name: Option<&str>) -> bool {
    matches!(
        name,
        Some("style" | "http://www.w3.org/1999/xhtml|style" | "http://www.w3.org/2000/svg|style")
    )
}

fn parse_view_box(s: &str) -> Option<(f64, f64, f64, f64)> {
    let mut vals = [0.0f64; 4];
    let mut rest = s;
    for slot in &mut vals {
        let (v, used) = parse_decimal_prefix(rest)?;
        *slot = v;
        rest = &rest[used..];
    }
    rest.trim()
        .is_empty()
        .then_some((vals[0], vals[1], vals[2], vals[3]))
}

fn unwrap_svg_cover(doc: &mut Document, xml: &Document, res_idx: usize) -> Result<bool> {
    let ch_root = xml.chapters[0].root;
    let mut root = xml.nodes[ch_root].first_child;
    while let Some(ri) = root
        && xml.nodes[ri].kind == NodeKind::Text
    {
        root = xml.nodes[ri].next_sibling;
    }
    let Some(root) = root else {
        return Ok(false);
    };
    let mut has_external = false;
    for n in &xml.nodes {
        if n.name.as_deref().map(local_name) != Some("image") {
            continue;
        }
        let href = n
            .attribute("http://www.w3.org/1999/xlink|href")
            .or_else(|| n.attribute("href"));
        if href.is_some_and(|h| h.starts_with("embed")) {
            has_external = true;
            break;
        }
    }
    if !has_external {
        return Ok(true);
    }
    let Some(box_attr) = xml.nodes[root].attribute("viewBox") else {
        return Ok(false);
    };
    let Some((vx, vy, vw, vh)) = parse_view_box(box_attr) else {
        return Ok(false);
    };
    if vx != 0.0 || vy != 0.0 || vw <= 0.0 || vh <= 0.0 {
        return Ok(false);
    }
    for attr in &xml.nodes[root].attributes {
        if !matches!(
            attr.name.as_str(),
            "viewBox" | "width" | "height" | "preserveAspectRatio" | "version" | "class" | "id"
        ) {
            return Ok(false);
        }
    }
    if let Some(par) = xml.nodes[root].attribute("preserveAspectRatio")
        && par != "xMidYMid meet"
    {
        return Ok(false);
    }
    let mut image = None;
    let mut child = xml.nodes[root].first_child;
    while let Some(ci) = child {
        let v = &xml.nodes[ci];
        if v.kind == NodeKind::Text {
            if v.text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                return Ok(false);
            }
        } else {
            if image.is_some() || v.name.as_deref().map(local_name) != Some("image") {
                return Ok(false);
            }
            image = Some(ci);
        }
        child = v.next_sibling;
    }
    let Some(image) = image else {
        return Ok(false);
    };
    for attr in &xml.nodes[image].attributes {
        if !matches!(
            local_name(&attr.name),
            "href" | "x" | "y" | "width" | "height"
        ) {
            return Ok(false);
        }
    }
    if let Some(ix) = xml.nodes[image].attribute("x")
        && ix != "0"
    {
        return Ok(false);
    }
    if let Some(iy) = xml.nodes[image].attribute("y")
        && iy != "0"
    {
        return Ok(false);
    }
    let (Some(iw_s), Some(ih_s)) = (
        xml.nodes[image].attribute("width"),
        xml.nodes[image].attribute("height"),
    ) else {
        return Ok(false);
    };
    let (Ok(iw), Ok(ih)) = (iw_s.parse::<f64>(), ih_s.parse::<f64>()) else {
        return Ok(false);
    };
    if !iw.is_finite() || !ih.is_finite() || (iw - vw).abs() > 0.0 || (ih - vh).abs() > 0.0 {
        return Ok(false);
    }
    let Some(href) = xml.nodes[image]
        .attribute("http://www.w3.org/1999/xlink|href")
        .or_else(|| xml.nodes[image].attribute("href"))
    else {
        return Ok(false);
    };
    if !href.starts_with("embed") {
        return Ok(false);
    }
    let mut replaced = false;
    let res_path = doc.resources[res_idx].path.clone();
    for node in &mut doc.nodes {
        if node.attribute("src") == Some(res_path.as_str()) {
            node.set_attribute("src", href)?;
            replaced = true;
        }
    }
    Ok(replaced)
}

fn connect_assets(
    doc: &mut Document,
    records: &[&[u8]],
    shared: &[&[u8]],
    flows: usize,
    source: Option<&dyn AssetSource>,
    require_renderable_images: bool,
) -> Result<()> {
    let mut ctx = AssetCtx::new(doc, records, shared, flows)?;
    ctx.source = source;
    ctx.rewrite_same_doc(doc)?;
    let mut head = 0usize;
    while head < ctx.queue.len() {
        let index = ctx.queue[head];
        head += 1;
        let old_bytes = if let Some(source) = source {
            let bytes = source.flow(index + 1)?;
            ctx.total_bytes += bytes.len();
            if ctx.total_bytes > Limits::MAX_INPUT as usize {
                return Err(Error::limit("KF8 flow budget exceeded"));
            }
            bytes
        } else {
            doc.resources[index].data.take().unwrap_or_default()
        };
        let old_len = old_bytes.len();
        let rewritten = if doc.resources[index].media_type == "text/css" {
            let css = std::str::from_utf8(&old_bytes)
                .map_err(|_| Error::encoding("KF8 CSS flow is not valid UTF-8"))?;
            ctx.rewrite_css(doc, css)?.into_bytes()
        } else {
            let mut xml = parse_xml_memory_tree(&old_bytes, "svg")?;
            let ch_root = xml.chapters[0].root;
            let mut root = xml.nodes[ch_root].first_child;
            while let Some(ri) = root
                && xml.nodes[ri].kind == NodeKind::Text
            {
                root = xml.nodes[ri].next_sibling;
            }
            let Some(root_idx) = root else {
                return Err(Error::format("KF8 SVG root is missing"));
            };
            let root_name = xml.nodes[root_idx].name.as_deref().unwrap_or("");
            if root_name != "svg" && root_name != "http://www.w3.org/2000/svg|svg" {
                return Err(Error::format("KF8 SVG root has an invalid namespace"));
            }
            ctx.rewrite_doc(doc, &mut xml)?;
            // Eager export preserves arbitrary SVG. A publication part must
            // render referenced bitmap content without a placeholder.
            if !unwrap_svg_cover(doc, &xml, index)? && require_renderable_images {
                return Err(Error::unsupported(
                    "KF8_SVG_BITMAP: composed, transformed or background SVG bitmaps are unsupported",
                ));
            }
            serialize_xml_node(&xml, ch_root, None)?
        };
        if rewritten.len() > (Limits::MAX_INPUT as usize).saturating_sub(ctx.total_bytes - old_len)
        {
            return Err(Error::limit("KF8 rewritten resource byte budget exceeded"));
        }
        ctx.total_bytes = ctx.total_bytes - old_len + rewritten.len();
        doc.resources[index].data = Some(rewritten);
    }
    Ok(())
}

/// Embed and mark the MOBI/KF8 cover image resource (`exr_mobi_cover`).
pub(crate) fn embed_cover(
    doc: &mut Document,
    records: &[&[u8]],
    shared: &[&[u8]],
    cover: u32,
) -> Result<()> {
    if cover == u32::MAX {
        return Ok(());
    }
    let path = format!("embed{:05}.bin", cover.saturating_add(1));
    let index = if let Some(idx) = doc.resources.iter().position(|r| r.path == path) {
        idx
    } else {
        let mut ctx = AssetCtx::new(doc, records, shared, 0)?;
        ctx.embed(
            doc,
            cover
                .checked_add(1)
                .ok_or_else(|| Error::format("MOBI cover overflow"))?,
        )?
    };
    if !doc.resources[index].media_type.starts_with("image/") {
        return Err(Error::format("MOBI cover is not an image"));
    }
    "cover-image".clone_into(&mut doc.resources[index].properties);
    Ok(())
}

#[derive(Clone)]
struct SourceMark {
    offset: usize,
    chapter: usize,
    id: Option<String>,
    declared_id: Option<String>,
}

struct SourcePart {
    start: usize,
    length: usize,
    first: Option<usize>,
    count: usize,
}

fn resolve_position_uri(
    doc: &Document,
    marks: &[SourceMark],
    parts: &[SourcePart],
    fragments: &[IndexItem],
    uri: &str,
) -> Result<Option<String>> {
    if !uri.starts_with("kindle:pos:") {
        return Ok(None);
    }
    let Some(rest) = uri.strip_prefix("kindle:pos:fid:") else {
        return Err(Error::format("Invalid or unsupported KF8 position URI"));
    };
    let mut at = 0usize;
    let fid = parse_base32(rest, &mut at)
        .ok_or_else(|| Error::format("Invalid or unsupported KF8 position URI"))?
        as usize;
    let Some(after_off) = rest[at..].strip_prefix(":off:") else {
        return Err(Error::format("Invalid or unsupported KF8 position URI"));
    };
    let mut off_at = 0usize;
    let off = parse_base32(after_off, &mut off_at)
        .ok_or_else(|| Error::format("Invalid or unsupported KF8 position URI"))?
        as usize;
    if off_at != after_off.len() || fid >= fragments.len() {
        return Err(Error::format("Invalid or unsupported KF8 position URI"));
    }
    let f = fragments[fid].as_book();
    let part_idx = f.file as usize;
    if part_idx >= doc.chapters.len() || off >= f.length as usize {
        return Err(Error::format("Invalid or unsupported KF8 position URI"));
    }
    let p = &parts[part_idx];
    let flabel = f.label as usize;
    if flabel < p.start || flabel - p.start > p.length || off >= p.length - (flabel - p.start) {
        return Err(Error::format("Invalid or unsupported KF8 position URI"));
    }
    let offset = (flabel - p.start) + off;
    let Some(first) = p.first else {
        return Ok(Some(format!(
            "{}#kf8-offset-{offset}",
            doc.chapters[part_idx].path
        )));
    };
    let slice = &marks[first..first + p.count];
    let pos = slice.partition_point(|m| m.offset <= offset);
    let id = pos.checked_sub(1).and_then(|i| slice[i].id.as_deref());
    let mut out = doc.chapters[part_idx].path.clone();
    if let Some(id_val) = id {
        out.push('#');
        out.push_str(&uri_path(id_val));
    }
    if out.len() >= 2048 {
        return Err(Error::limit("KF8 position URI exceeds limit"));
    }
    Ok(Some(out))
}

fn connect_positions(
    doc: &mut Document,
    marks: &[SourceMark],
    parts: &[SourcePart],
    fragments: &[IndexItem],
) -> Result<()> {
    // Reject duplicate anchor IDs within the same chapter.
    let mut ids: Vec<(usize, &str)> = marks
        .iter()
        .filter_map(|m| m.declared_id.as_deref().map(|id| (m.chapter, id)))
        .collect();
    ids.sort_unstable();
    for pair in ids.windows(2) {
        if pair[0] == pair[1] {
            return Err(Error::format("Duplicate KF8 anchor ID"));
        }
    }
    for i in 0..doc.nodes.len() {
        let attr_count = doc.nodes[i].attributes.len();
        for j in 0..attr_count {
            let local = local_name(&doc.nodes[i].attributes[j].name);
            if local != "href" {
                continue;
            }
            let val = doc.nodes[i].attributes[j].value.clone();
            if let Some(target) = resolve_position_uri(doc, marks, parts, fragments, &val)? {
                doc.nodes[i].attributes[j].value = target;
            }
        }
    }
    Ok(())
}

struct PositionCtx<'a> {
    doc: &'a Document,
    marks: &'a [SourceMark],
    parts: &'a [SourcePart],
    fragments: &'a [IndexItem],
}

fn append_guide(
    ctx: &PositionCtx<'_>,
    records: &[&[u8]],
    first: u32,
    base_count: usize,
    xml: &mut String,
) -> Result<()> {
    if first == u32::MAX {
        return Ok(());
    }
    let table = read_index(records, first as usize, 3)?;
    let strings = read_cncx(records, first as usize)?;
    xml.push_str("<navList class=\"landmarks\"><navLabel><text>Landmarks</text></navLabel>");
    let mut emitted = 0usize;
    for (i, item) in table.iter().enumerate() {
        let v = item.as_guide();
        let label = find_cncx(&strings, v.title)
            .ok_or_else(|| Error::format("Invalid or oversized KF8 guide metadata"))?;
        let mut kind = std::str::from_utf8(&v.kind)
            .map_err(|_| Error::encoding("KF8 guide type is not valid UTF-8"))?;
        if kind.is_empty() {
            return Err(Error::format("Invalid or oversized KF8 guide metadata"));
        }
        if !is_valid_xml_text(kind) {
            return Err(Error::encoding("KF8 guide type contains invalid XML text"));
        }
        if kind == "thumbimagestandard" {
            continue;
        }
        if base_count >= MAX_NAV_ENTRIES || emitted >= MAX_NAV_ENTRIES - base_count {
            return Err(Error::limit("KF8 guide entry limit exceeded"));
        }
        emitted += 1;
        if kind == "start" {
            kind = "text";
        }
        let uri = format!(
            "kindle:pos:fid:{}:off:{}",
            to_base32(v.fid),
            to_base32(v.offset)
        );
        let target = resolve_position_uri(ctx.doc, ctx.marks, ctx.parts, ctx.fragments, &uri)?
            .unwrap_or_default();
        let _ = write!(
            xml,
            "<navTarget id=\"guide{i}\" class=\"{}\"><navLabel><text>{}</text></navLabel><content src=\"{}\"/></navTarget>",
            xml_escape(kind),
            xml_escape(label),
            xml_escape(&target),
        );
    }
    xml.push_str("</navList>");
    Ok(())
}

// A reconstructed document needs an exportable NCX. A lazy publication
// exposes only authored records, including when the guide fills the budget.
#[derive(Clone, Copy)]
enum NavigationTarget {
    Document,
    Publication,
}

fn build_kf8_navigation(
    doc: &mut Document,
    marks: &[SourceMark],
    parts: &[SourcePart],
    fragments: &[IndexItem],
    records: &[&[u8]],
    header: &[u8],
    target: NavigationTarget,
) -> Result<()> {
    let first = be32(header, 244);
    let guide = be32(header, 260);
    if first == u32::MAX && guide == u32::MAX {
        return Ok(());
    }
    let mut table = Vec::new();
    let mut strings = Vec::new();
    if first != u32::MAX {
        table = read_index(records, first as usize, 2)?;
        if table.is_empty() {
            return Err(Error::format("Invalid KF8 navigation table"));
        }
        strings = read_cncx(records, first as usize)?;
        let mut parents = vec![None; table.len()];
        let mut first_child = vec![None; table.len()];
        let mut last_child = vec![None; table.len()];
        let mut ends = vec![table.len(); table.len()];
        let mut stack: Vec<usize> = Vec::new();
        for (i, item) in table.iter().enumerate() {
            let v = item.as_nav();
            if v.level > 250 || v.level as usize > stack.len() {
                return Err(Error::format("Invalid KF8 navigation hierarchy"));
            }
            while stack.len() > v.level as usize {
                let top = stack.pop().unwrap();
                ends[top] = i;
            }
            parents[i] = stack.last().copied();
            if (v.present & 4) != 0 {
                let expected = if v.parent == u32::MAX {
                    None
                } else {
                    Some(v.parent as usize)
                };
                if expected != parents[i] {
                    return Err(Error::format("Invalid KF8 navigation parent link"));
                }
            }
            if let Some(p) = parents[i] {
                if first_child[p].is_none() {
                    first_child[p] = Some(i);
                }
                last_child[p] = Some(i);
            }
            stack.push(i);
        }
        for (i, item) in table.iter().enumerate() {
            let v = item.as_nav();
            if (v.present & 0x18) == 0 {
                continue;
            }
            if (v.present & 0x18) != 0x18 {
                return Err(Error::format("Incomplete KF8 navigation child range"));
            }
            if let Some(fc) = first_child[i] {
                let lc = last_child[i].unwrap_or(fc);
                if v.first as usize != fc || (v.last as usize) < lc || (v.last as usize) >= ends[i]
                {
                    return Err(Error::format("Invalid KF8 navigation child range"));
                }
            } else if v.first != u32::MAX || v.last != u32::MAX {
                return Err(Error::format("Invalid KF8 navigation leaf child range"));
            }
        }
    }

    let mut xml = String::from(
        "<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\"><head/><docTitle><text>Contents</text></docTitle><navMap>",
    );
    let mut depth = 0usize;
    let synthesize = first == u32::MAX && matches!(target, NavigationTarget::Document);
    if synthesize {
        for (i, ch) in doc.chapters.iter().enumerate() {
            let _ = write!(
                xml,
                "<navPoint id=\"part{i}\"><navLabel><text>{}</text></navLabel><content src=\"{}\"/></navPoint>",
                xml_escape(&ch.id),
                xml_escape(&ch.path),
            );
        }
    } else {
        for (i, item) in table.iter().enumerate() {
            let v = item.as_nav();
            let label = find_cncx(&strings, v.title)
                .ok_or_else(|| Error::format("Invalid KF8 navigation CNCX label"))?;
            while depth > v.level as usize {
                xml.push_str("</navPoint>");
                depth -= 1;
            }
            let uri = format!(
                "kindle:pos:fid:{}:off:{}",
                to_base32(v.fid),
                to_base32(v.offset)
            );
            let target =
                resolve_position_uri(doc, marks, parts, fragments, &uri)?.unwrap_or_default();
            let _ = write!(
                xml,
                "<navPoint id=\"n{i}\" playOrder=\"{}\"><navLabel><text>{}</text></navLabel><content src=\"{}\"/>",
                i + 1,
                xml_escape(label),
                xml_escape(&target),
            );
            depth += 1;
        }
        while depth > 0 {
            xml.push_str("</navPoint>");
            depth -= 1;
        }
    }
    xml.push_str("</navMap>");
    let base_count = if synthesize {
        doc.chapters.len()
    } else {
        table.len()
    };
    append_guide(
        &PositionCtx {
            doc,
            marks,
            parts,
            fragments,
        },
        records,
        guide,
        base_count,
        &mut xml,
    )?;
    xml.push_str("</ncx>");
    let idx = add_book_resource(
        doc,
        "kf8-navigation.ncx",
        "application/x-dtbncx+xml",
        xml.into_bytes(),
    )?;
    doc.has_ncx = true;
    doc.ncx_resource = Some(idx);
    Ok(())
}

/// Build MOBI legacy NCX INDX/CNCX navigation (`exr_mobi_navigation`).
pub(crate) fn build_mobi_navigation(
    doc: &mut Document,
    records: &[&[u8]],
    positions: &[usize],
    nodes: &[usize],
) -> Result<()> {
    let h = records[0];
    if be32(h, 20) < 232 {
        return Ok(());
    }
    let nav_rec = be32(h, 244);
    if nav_rec == u32::MAX {
        return Ok(());
    }
    let nav = read_index(records, nav_rec as usize, 4)?;
    let strings = read_cncx(records, nav_rec as usize)?;
    let text_len = be32(h, 4) as usize;
    let mut xml = String::from("<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\"><navMap>");
    let mut depth = 0usize;
    for (i, item) in nav.iter().enumerate() {
        let v = item.as_nav();
        let label = find_cncx(&strings, v.title);
        if label.is_none()
            || positions.is_empty()
            || v.level > 250
            || v.level as usize > depth
            || v.fid as usize >= text_len
        {
            return Err(Error::format(
                "MOBI_INDEX: invalid CNCX label, hierarchy or byte target",
            ));
        }
        while depth > v.level as usize {
            xml.push_str("</navPoint>");
            depth -= 1;
        }
        let lo = positions.partition_point(|&p| p <= v.fid as usize);
        let mark_idx = lo.saturating_sub(1);
        let target_node = nodes[mark_idx];
        let anchor = if let Some(existing) = doc.nodes[target_node].attribute("id") {
            existing.to_owned()
        } else {
            let id = format!("filepos-{}", positions[mark_idx]);
            doc.nodes[target_node].set_attribute("id", &id)?;
            id
        };
        let ch_idx = doc.nodes[target_node].chapter.unwrap_or(0);
        let ch_path = &doc.chapters[ch_idx].path;
        let _ = write!(
            xml,
            "<navPoint id=\"n{i}\"><navLabel><text>{}</text></navLabel><content src=\"{}#{}\"/>",
            xml_escape(label.unwrap_or("")),
            xml_escape(ch_path),
            xml_escape(&anchor),
        );
        depth += 1;
    }
    while depth > 0 {
        xml.push_str("</navPoint>");
        depth -= 1;
    }
    xml.push_str("</navMap></ncx>");
    let idx = add_book_resource(
        doc,
        "mobi-navigation.ncx",
        "application/x-dtbncx+xml",
        xml.into_bytes(),
    )?;
    doc.has_ncx = true;
    doc.ncx_resource = Some(idx);
    Ok(())
}

/// Reconstruct KF8/AZW3 XHTML parts, flows, positions, assets, and navigation (`exr_kf8`).
pub(crate) fn parse_kf8(
    doc: &mut Document,
    records: &[&[u8]],
    shared: &[&[u8]],
    text: &[u8],
) -> Result<()> {
    let h = records[0];
    if be32(h, 20) < 248 {
        return Err(Error::format("Invalid or unsupported KF8 header"));
    }
    let skel_rec = be32(h, 252);
    let frags_rec = be32(h, 248);
    let flows = be32(h, 196) as usize;
    let fdst = be32(h, 192) as usize;
    if flows > MAX_RESOURCES {
        return Err(Error::limit("KF8 flow count exceeds limit"));
    }
    let mut flow_size = text.len();
    if flows > 1 {
        if fdst >= records.len() {
            return Err(Error::format("Invalid KF8 FDST record index"));
        }
        let r = records[fdst];
        if r.len() < 12
            || &r[0..4] != b"FDST"
            || be32(r, 4) != 12
            || be32(r, 8) as usize != flows
            || flows > (r.len() - 12) / 8
        {
            return Err(Error::format("Invalid KF8 FDST header"));
        }
        let mut end = 0usize;
        for i in 0..flows {
            let start = be32(r, 12 + i * 8) as usize;
            let stop = be32(r, 16 + i * 8) as usize;
            if start != end || start > stop || stop > text.len() {
                return Err(Error::format("Invalid KF8 FDST flow range"));
            }
            if i == 0 {
                flow_size = stop;
            } else {
                let path = format!("flow{i:04}.bin");
                add_book_resource(
                    doc,
                    &path,
                    "application/octet-stream",
                    text[start..stop].to_vec(),
                )?;
            }
            end = stop;
        }
        if end != text.len() {
            return Err(Error::format("KF8 FDST flows do not cover text"));
        }
    }

    let skeletons = if skel_rec != u32::MAX {
        let sk = read_index(records, skel_rec as usize, 0)?;
        if sk.is_empty() || sk.len() > MAX_CHAPTERS {
            return Err(Error::format("Invalid KF8 skeleton index"));
        }
        sk
    } else if frags_rec != u32::MAX {
        return Err(Error::format("KF8 fragments require a skeleton index"));
    } else {
        Vec::new()
    };
    let fragments = if skel_rec != u32::MAX && frags_rec != u32::MAX {
        read_index(records, frags_rec as usize, 1)?
    } else {
        Vec::new()
    };

    let part_count = if skeletons.is_empty() {
        1
    } else {
        skeletons.len()
    };
    let mut parts = Vec::with_capacity(part_count);
    let mut marks: Vec<SourceMark> = Vec::new();
    let mut frag_cursor = 0usize;
    let mut work = 0usize;
    let max_work = (Limits::MAX_INPUT as usize) * 2;
    let mut prev_end = 0usize;

    for i in 0..part_count {
        let v = if skeletons.is_empty() {
            BookEntry {
                length: flow_size as u32,
                ..BookEntry::default()
            }
        } else {
            *skeletons[i].as_book()
        };
        let v_start = v.start as usize;
        let v_len = v.length as usize;
        let v_frags = v.fragments as usize;
        if v_start > flow_size
            || v_len > flow_size - v_start
            || v_frags > fragments.len() - frag_cursor
            || (i > 0 && v_start < prev_end)
        {
            return Err(Error::format("Invalid KF8 skeleton span"));
        }
        let mut part = Vec::with_capacity(v_len);
        part.extend_from_slice(&text[v_start..v_start + v_len]);
        let mut base = v_start + v_len;
        for _ in 0..v_frags {
            let f = fragments[frag_cursor].as_book();
            frag_cursor += 1;
            let f_label = f.label as usize;
            let f_len = f.length as usize;
            if f.file as usize != i
                || f_label < v_start
                || f_label - v_start > part.len()
                || base > flow_size
                || f_len > flow_size - base
            {
                return Err(Error::format("Invalid KF8 fragment insertion"));
            }
            let insert = f_label - v_start;
            let shift = part.len() - insert;
            if f_len > Limits::MAX_TEXT.saturating_sub(part.len())
                || shift > max_work.saturating_sub(work)
            {
                return Err(Error::limit("KF8 reconstruction exceeds work budget"));
            }
            work += shift;
            part.splice(insert..insert, text[base..base + f_len].iter().copied());
            base += f_len;
        }
        prev_end = base;

        let path = format!("part{i:04}.xhtml");
        let res_idx = add_book_resource(doc, &path, "application/xhtml+xml", part.clone())?;
        let first_mark = marks.len();
        let mut raw_marks: Vec<(usize, usize)> = Vec::new();
        let mut hook = |offset: usize, node_idx: usize| -> Result<()> {
            raw_marks.push((offset, node_idx));
            Ok(())
        };
        parse_xml_chapter(doc, &part, res_idx, true, true, "html", Some(&mut hook))?;
        let mut mark_count = 0usize;
        for (offset, node_idx) in raw_marks {
            let is_body = doc.nodes[node_idx].name.as_deref().map(local_name) == Some("body");
            let mut declared_id = doc.nodes[node_idx]
                .attribute("id")
                .or_else(|| {
                    doc.nodes[node_idx].attribute("http://www.w3.org/XML/1998/namespace|id")
                })
                .map(str::to_owned);
            if declared_id.is_none()
                && doc.nodes[node_idx].name.as_deref().map(local_name) == Some("a")
                && let Some(name_attr) = doc.nodes[node_idx]
                    .attribute("name")
                    .filter(|s| !s.is_empty())
            {
                let copied = name_attr.to_owned();
                doc.nodes[node_idx].set_attribute("id", &copied)?;
                declared_id = Some(copied);
            }
            if !is_body && declared_id.as_deref().is_none_or(str::is_empty) {
                continue;
            }
            let id = if is_body { None } else { declared_id.clone() };
            marks.push(SourceMark {
                offset,
                chapter: i,
                id,
                declared_id,
            });
            mark_count += 1;
        }
        parts.push(SourcePart {
            start: v_start,
            length: part.len(),
            first: Some(first_mark),
            count: mark_count,
        });
    }
    if frag_cursor != fragments.len() {
        return Err(Error::format("KF8 unreferenced fragments remain"));
    }
    connect_positions(doc, &marks, &parts, &fragments)?;
    build_kf8_navigation(
        doc,
        &marks,
        &parts,
        &fragments,
        records,
        h,
        NavigationTarget::Document,
    )?;
    connect_assets(doc, records, shared, flows, None, false)?;
    let _ = std::mem::size_of::<Chapter>();
    Ok(())
}
