// SPDX-License-Identifier: MIT

//! PalmDOC / Mobipocket / KF8 (AZW3) container parsing, record trailers,
//! EXTH metadata, hybrid BOUNDARY switching, and tolerant Mobipocket HTML
//! mirroring `src/formats.c` and `src/book.c`.

use exreader_core::document::{Chapter, DocNode, Document, MAX_CHAPTERS, NodeKind};
use exreader_core::error::{Error, Format, Limits, Result};
use exreader_core::text::{MetadataEntry, is_valid_xml_text, windows1252};

use crate::huff::{HuffDecoder, be16, be32, decode_palmdoc};
use crate::kf8::{add_book_resource, build_mobi_navigation, embed_cover, parse_kf8};
use crate::navigation::parse_epub_navigation;

/// Parse a `.mobi`, `.azw`, `.azw3`, `.prc`, or `.kf8` container from memory.
pub fn parse_mobi(data: &[u8]) -> Result<Document> {
    if data.is_empty() || data.len() as u64 > Limits::MAX_INPUT {
        return Err(if data.len() as u64 > Limits::MAX_INPUT {
            Error::limit("MOBI exceeds 128 MiB limit")
        } else {
            Error::argument("Invalid MOBI bytes")
        });
    }
    if data.len() < 94 || &data[60..68] != b"BOOKMOBI" {
        return Err(Error::format("Not a MOBI container"));
    }
    let count = usize::from(be16(data, 76));
    if count < 2 || count > (data.len() - 78) / 8 {
        return Err(Error::format("Invalid MOBI record directory"));
    }
    let mut records = Vec::with_capacity(count);
    for i in 0..count {
        let start = be32(data, 78 + i * 8) as usize;
        let stop = if i + 1 < count {
            be32(data, 78 + (i + 1) * 8) as usize
        } else {
            data.len()
        };
        if start < 78 + count * 8 || start > stop || stop > data.len() {
            return Err(Error::format(
                "MOBI_HEADER: invalid directory, header, encoding or compression",
            ));
        }
        records.push(&data[start..stop]);
    }

    let mut view: &[&[u8]] = &records;
    let mut shared: &[&[u8]] = &[];
    let mut h = view[0];
    if h.len() >= 16 && be16(h, 12) != 0 {
        return Err(Error::unsupported(
            "MOBI_DRM: encrypted text records are unsupported",
        ));
    }
    let mut header_size = mobi_header_size(h).ok_or_else(|| {
        Error::format("MOBI_HEADER: invalid directory, header, encoding or compression")
    })?;
    let mut meta = parse_mobi_metadata(h, header_size)?;
    let mut title_encoding = be32(h, 28);

    // Hybrid MOBI+KF8 switching at EXTH 121 BOUNDARY record.
    if be32(h, 36) < 8 && meta.boundary != u32::MAX {
        let boundary = meta.boundary as usize;
        let first_img = be32(h, 108) as usize;
        let old_count = usize::from(be16(h, 8));
        if old_count == 0
            || old_count >= count
            || boundary <= old_count + 1
            || boundary >= count
            || records[boundary - 1] != b"BOUNDARY"
        {
            return Err(Error::format("Invalid hybrid MOBI/KF8 BOUNDARY record"));
        }
        if first_img != u32::MAX as usize {
            if first_img <= old_count || first_img > boundary - 1 {
                return Err(Error::format("Invalid hybrid MOBI/KF8 shared record range"));
            }
            shared = &records[first_img..boundary - 1];
        }
        view = &records[boundary..];
        h = view[0];
        if h.len() >= 16 && be16(h, 12) != 0 {
            return Err(Error::format(
                "Invalid hybrid MOBI/KF8 BOUNDARY: encrypted KF8 header",
            ));
        }
        header_size = mobi_header_size(h).ok_or_else(|| {
            Error::format("MOBI_HEADER: invalid directory, header, encoding or compression")
        })?;
        if be32(h, 36) != 8 {
            return Err(Error::format("Hybrid MOBI BOUNDARY does not start KF8"));
        }
        let prefix = meta;
        meta = parse_mobi_metadata(h, header_size)?;
        if meta.title.is_none() {
            meta.title = prefix.title;
        } else {
            title_encoding = be32(h, 28);
        }
        if !meta.has_cover {
            meta.cover = prefix.cover;
            meta.has_cover = prefix.has_cover;
        }
        if meta.metadata.is_empty() && !prefix.metadata.is_empty() {
            meta.metadata = prefix.metadata;
        }
    }

    let compression = be16(h, 0);
    let text_count = usize::from(be16(h, 8));
    let encoding = be32(h, 28);
    let version = be32(h, 36);
    if version > 8 {
        return Err(Error::format("Unsupported MOBI version"));
    }
    let declared_len = be32(h, 4) as usize;
    if text_count == 0
        || text_count >= view.len()
        || declared_len == 0
        || (encoding != 65_001 && encoding != 1252)
    {
        return Err(Error::format(
            "MOBI_HEADER: invalid directory, header, encoding or compression",
        ));
    }
    if declared_len > Limits::MAX_TEXT {
        return Err(Error::limit("MOBI text length exceeds limit"));
    }

    let mut doc = Document::new_empty(Format::Mobi);
    if let Some(raw_title) = meta.title {
        doc.title = decode_mobi_title(raw_title, title_encoding)?;
    }
    doc.metadata = meta.metadata;
    if let Some(lang) = doc.metadata.iter().find(|m| m.key == "language") {
        doc.language = Some(lang.value.clone());
    }

    let mut extent = declared_len;
    if version == 8 && header_size >= 248 && be32(h, 196) > 1 {
        let fdst = be32(h, 192) as usize;
        let flows = be32(h, 196) as usize;
        if fdst >= view.len() || flows > 10_000 || view[fdst].len() < 12 {
            return Err(Error::format("Invalid KF8 FDST record"));
        }
        let f = view[fdst];
        if flows > (f.len() - 12) / 8
            || &f[0..4] != b"FDST"
            || be32(f, 4) != 12
            || be32(f, 8) as usize != flows
        {
            return Err(Error::format("Invalid KF8 FDST header"));
        }
        extent = be32(f, 8 + flows * 8) as usize;
        if extent == 0
            || (declared_len != extent && declared_len != be32(f, 16) as usize)
            || extent > Limits::MAX_TEXT
        {
            return Err(Error::format("Invalid KF8 FDST total extent"));
        }
        let mut prev = 0usize;
        for j in 0..flows {
            let fstart = be32(f, 12 + j * 8) as usize;
            let fstop = be32(f, 16 + j * 8) as usize;
            if fstart != prev || fstart > fstop || fstop > extent {
                return Err(Error::format("Invalid KF8 FDST flow interval"));
            }
            prev = fstop;
        }
        if prev != extent {
            return Err(Error::format("KF8 FDST flow mismatch"));
        }
    }

    let flags = if header_size >= 228 && be32(h, 104) >= 5 {
        u32::from(be16(h, 242))
    } else {
        0
    };

    let mut huff = if compression == 0x4448 {
        let first = be32(h, 112) as usize;
        let number = be32(h, 116) as usize;
        if first <= text_count || first >= view.len() || number < 2 || number > view.len() - first {
            return Err(Error::format("Invalid MOBI HUFF/CDIC record range"));
        }
        Some(HuffDecoder::open(&view[first..first + number])?)
    } else if compression == 1 || compression == 2 {
        None
    } else {
        return Err(Error::format("Unsupported MOBI compression method"));
    };

    let mut decoded = Vec::new();
    for &rec in &view[1..=text_count] {
        let stripped = strip_trailer(rec, flags)?;
        if let Some(decoder) = huff.as_mut() {
            decoder.decode_record(stripped, &mut decoded)?;
        } else if compression == 2 {
            decode_palmdoc(stripped, &mut decoded)?;
        } else {
            if stripped.len() > Limits::MAX_TEXT.saturating_sub(decoded.len()) {
                return Err(Error::limit("MOBI text allocation limit"));
            }
            decoded.extend_from_slice(stripped);
        }
    }
    if extent > decoded.len() {
        return Err(Error::format(
            "MOBI_TEXT_LENGTH: decoded bytes shorter than PalmDOC length",
        ));
    }
    decoded.truncate(extent);

    if version == 8 {
        if encoding != 65_001 {
            return Err(Error::encoding("KF8_ENCODING: KF8 requires UTF-8"));
        }
        parse_kf8(&mut doc, view, shared, &decoded)?;
    } else {
        parse_mobi_html(&mut doc, view, &decoded, encoding)?;
    }
    if meta.cover != u32::MAX {
        embed_cover(&mut doc, view, shared, meta.cover)?;
    }
    doc.finish_projection()?;
    if doc.chapters.is_empty() && doc.blocks().is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    match parse_epub_navigation(&doc) {
        Ok(nav) => doc.navigation = nav,
        Err(err) => doc.navigation_error = Some(err.message),
    }
    Ok(doc)
}

pub(crate) fn mobi_header_size(h: &[u8]) -> Option<usize> {
    if h.len() < 132 || &h[16..20] != b"MOBI" || be16(h, 12) != 0 {
        return None;
    }
    let size = be32(h, 20) as usize;
    (size >= 116 && size <= h.len() - 16).then_some(size)
}

pub(crate) struct MobiMeta<'a> {
    pub(crate) boundary: u32,
    pub(crate) cover: u32,
    pub(crate) has_cover: bool,
    pub(crate) title: Option<&'a [u8]>,
    pub(crate) metadata: Vec<MetadataEntry>,
}

pub(crate) fn parse_mobi_metadata(h: &[u8], header_size: usize) -> Result<MobiMeta<'_>> {
    let offset = header_size + 16;
    let title_off = be32(h, 84) as usize;
    let mut title_len = be32(h, 88) as usize;
    let mut meta = MobiMeta {
        boundary: u32::MAX,
        cover: u32::MAX,
        has_cover: false,
        title: None,
        metadata: Vec::new(),
    };
    if title_len != 0 {
        if title_off < offset || title_off > h.len() || title_len > h.len() - title_off {
            return Err(Error::format("Invalid MOBI title or EXTH metadata"));
        }
        if title_len > 65_536 {
            return Err(Error::limit("MOBI title exceeds 64 KiB"));
        }
        while title_len > 0 && h[title_off + title_len - 1] == 0 {
            title_len -= 1;
        }
        if title_len > 0 {
            meta.title = Some(&h[title_off..title_off + title_len]);
        }
    }
    if (be32(h, 128) & 64) == 0 {
        return Ok(meta);
    }
    if h.len() - offset < 12 || &h[offset..offset + 4] != b"EXTH" {
        return Err(Error::format("Invalid MOBI title or EXTH metadata"));
    }
    let s = &h[offset..];
    let length = be32(s, 4) as usize;
    let count = be32(s, 8) as usize;
    if length < 12 || length > s.len() || count > (length - 12) / 8 {
        return Err(Error::format("Invalid MOBI title or EXTH metadata"));
    }
    if count > Limits::MAX_NODES {
        return Err(Error::limit("MOBI EXTH item limit exceeded"));
    }
    let mut at = 12usize;
    let mut found_boundary = false;
    for _ in 0..count {
        if length - at < 8 {
            return Err(Error::format("Invalid MOBI title or EXTH metadata"));
        }
        let rec_type = be32(s, at);
        let item_len = be32(s, at + 4) as usize;
        if item_len < 8 || item_len > length - at {
            return Err(Error::format("Invalid MOBI title or EXTH metadata"));
        }
        let payload = &s[at + 8..at + item_len];
        match rec_type {
            121 => {
                if found_boundary || item_len != 12 {
                    return Err(Error::format("Invalid MOBI title or EXTH metadata"));
                }
                found_boundary = true;
                meta.boundary = be32(s, at + 8);
            }
            201 => {
                if item_len != 12 {
                    return Err(Error::format("Invalid MOBI title or EXTH metadata"));
                }
                let cover = be32(s, at + 8);
                if meta.has_cover && meta.cover != cover {
                    return Err(Error::format("Invalid MOBI title or EXTH metadata"));
                }
                meta.cover = cover;
                meta.has_cover = true;
            }
            503 => {
                let mut size = payload.len();
                if size > 65_536 {
                    return Err(Error::limit("MOBI updated title exceeds 64 KiB"));
                }
                while size > 0 && payload[size - 1] == 0 {
                    size -= 1;
                }
                if size > 0 {
                    meta.title = Some(&payload[..size]);
                }
            }
            100 | 101 | 103 | 104 | 105 | 524 => {
                let key = match rec_type {
                    100 => "author",
                    101 => "publisher",
                    103 => "description",
                    104 => "isbn",
                    105 => "subject",
                    524 => "language",
                    _ => unreachable!(),
                };
                if let Ok(val) = std::str::from_utf8(payload) {
                    let trimmed = val.trim_end_matches('\0').trim();
                    if !trimmed.is_empty() && meta.metadata.len() < 256 {
                        meta.metadata.push(MetadataEntry {
                            key: key.to_owned(),
                            value: trimmed.to_owned(),
                        });
                    }
                }
            }
            _ => {}
        }
        at += item_len;
    }
    if s[at..length].iter().any(|&b| b != 0) {
        return Err(Error::format("Invalid MOBI title or EXTH metadata"));
    }
    Ok(meta)
}

pub(crate) fn decode_mobi_title(raw: &[u8], encoding: u32) -> Result<String> {
    let title = match encoding {
        1252 => raw.iter().map(|&b| windows1252(b)).collect::<String>(),
        65_001 => std::str::from_utf8(raw)
            .map_err(|_| Error::encoding("MOBI title decoding failed"))?
            .to_owned(),
        _ => return Err(Error::format("Unsupported MOBI title encoding")),
    };
    if title.len() > 65_536 {
        return Err(Error::limit("MOBI title exceeds 64 KiB"));
    }
    if !is_valid_xml_text(&title) {
        return Err(Error::encoding(
            "MOBI title contains invalid XML characters",
        ));
    }
    Ok(title)
}

/// Remove the optional MOBI extra-data entries and multibyte overlap
/// before passing an individual record to a text decoder.
pub fn strip_trailer(mut record: &[u8], flags: u32) -> Result<&[u8]> {
    let mut entries = flags >> 1;
    while entries != 0 {
        if (entries & 1) != 0 {
            let mut value = 0usize;
            let mut k = 0usize;
            let mut terminated = false;
            while k < 4 && k < record.len() {
                let byte = record[record.len() - k - 1];
                value |= usize::from(byte & 127) << (7 * k);
                if (byte & 128) != 0 {
                    terminated = true;
                    break;
                }
                k += 1;
            }
            if !terminated || value < k + 1 || value > record.len() {
                return Err(Error::format("Invalid MOBI record trailer"));
            }
            record = &record[..record.len() - value];
        }
        entries >>= 1;
    }
    if (flags & 1) != 0 {
        let Some(&last) = record.last() else {
            return Err(Error::format("Missing MOBI multibyte trailer"));
        };
        let overlap = usize::from(last & 3) + 1;
        if overlap > record.len() {
            return Err(Error::format("Invalid MOBI multibyte trailer"));
        }
        record = &record[..record.len() - overlap];
    }
    Ok(record)
}

pub(crate) fn add_book_chapter(doc: &mut Document) -> Result<usize> {
    if doc.chapters.len() >= MAX_CHAPTERS {
        return Err(Error::limit("Book exceeds 10000 sections"));
    }
    if doc.nodes.is_empty() {
        doc.push_node(None, None, NodeKind::Document, None, None)?;
    }
    let part = doc.chapters.len();
    let path = format!("part{part:04}.xhtml");
    let res_idx = add_book_resource(doc, &path, "application/xhtml+xml", Vec::new())?;
    let root = doc.push_node(Some(0), Some(part), NodeKind::Chapter, None, None)?;
    doc.chapters.push(Chapter {
        id: path.clone(),
        path,
        root,
        resource: Some(res_idx),
        in_spine: true,
        linear: true,
    });
    let html = doc.push_node(
        Some(root),
        Some(part),
        NodeKind::Element,
        Some("html".to_owned()),
        None,
    )?;
    doc.push_node(
        Some(html),
        Some(part),
        NodeKind::Element,
        Some("body".to_owned()),
        None,
    )
}

fn unescape_mobi(raw: &[u8], encoding: u32) -> Result<String> {
    let mut out = String::with_capacity(raw.len());
    let mut idx = 0usize;
    while idx < raw.len() {
        let mut cp = u32::from(raw[idx]);
        idx += 1;
        if cp == u32::from(b'&') {
            let mut end = idx;
            while end < raw.len()
                && end - idx < 20
                && raw[end] != b';'
                && !raw[end].is_ascii_whitespace()
            {
                end += 1;
            }
            if end < raw.len() && raw[end] == b';' {
                let ent = &raw[idx..end];
                let decoded = match ent {
                    b"amp" => Some(u32::from(b'&')),
                    b"lt" => Some(u32::from(b'<')),
                    b"gt" => Some(u32::from(b'>')),
                    b"quot" => Some(u32::from(b'"')),
                    b"apos" => Some(u32::from(b'\'')),
                    b"nbsp" => Some(160),
                    _ if ent.starts_with(b"#") && ent.len() > 1 => {
                        let (digits, radix) = if ent[1] == b'x' || ent[1] == b'X' {
                            (&ent[2..], 16u32)
                        } else {
                            (&ent[1..], 10u32)
                        };
                        let mut val = 0u32;
                        let mut ok = !digits.is_empty();
                        for &byte in digits {
                            let digit = match byte.to_ascii_lowercase() {
                                b'0'..=b'9' => u32::from(byte - b'0'),
                                b'a'..=b'f' => u32::from(byte - b'a' + 10),
                                _ => 99,
                            };
                            if digit >= radix {
                                ok = false;
                                break;
                            }
                            match val
                                .checked_mul(radix)
                                .and_then(|acc| acc.checked_add(digit))
                            {
                                Some(acc) if acc <= 0x10_ffff => val = acc,
                                _ => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        ok.then_some(val)
                    }
                    _ => None,
                };
                if let Some(val) = decoded
                    && val != 0
                    && !(0xd800..=0xdfff).contains(&val)
                {
                    cp = val;
                    idx = end + 1;
                }
            }
        } else if encoding == 1252 {
            cp = windows1252(cp as u8) as u32;
        } else if cp >= 128 {
            let start = idx - 1;
            let rest = &raw[start..];
            let expected = if (0xc0..0xe0).contains(&rest[0]) {
                2
            } else if (0xe0..0xf0).contains(&rest[0]) {
                3
            } else if (0xf0..0xf8).contains(&rest[0]) {
                4
            } else {
                return Err(Error::encoding("MOBI text has invalid encoding"));
            };
            if rest.len() < expected {
                return Err(Error::encoding("MOBI text has invalid encoding"));
            }
            let ch = std::str::from_utf8(&rest[..expected])
                .map_err(|_| Error::encoding("MOBI text has invalid encoding"))?
                .chars()
                .next()
                .ok_or_else(|| Error::encoding("MOBI text has invalid encoding"))?;
            idx = start + expected;
            cp = ch as u32;
        }
        if cp == 0 {
            continue;
        }
        let ch =
            char::from_u32(cp).ok_or_else(|| Error::encoding("MOBI text has invalid encoding"))?;
        out.push(ch);
    }
    Ok(out)
}

fn parse_ascii_usize(s: &str) -> Option<usize> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<usize>().ok()
}

// Mobipocket uses width and height on text blocks for indentation and space
// above the block. Keep image dimensions in their original attributes. Only
// put validated tokens in a hint, before any authored inline declarations.
fn mobi_presentation(node: &mut DocNode, tag: &str) -> Result<()> {
    let block = matches!(node.kind, NodeKind::Paragraph | NodeKind::Heading) || tag == "div";
    if !block && !matches!(tag, "blockquote" | "center" | "img") {
        return Ok(());
    }
    let token = |name: &str| {
        let value = node.attribute(name)?.trim_ascii();
        (1..=29)
            .contains(&value.len())
            .then(|| value.to_ascii_lowercase())
    };
    let mut css = String::new();
    if tag == "center" {
        css.push_str("display:block;text-align:center;");
    } else if let Some(align) = token("align")
        && matches!(align.as_str(), "left" | "center" | "right" | "justify")
    {
        css.push_str("text-align:");
        css.push_str(&align);
        css.push(';');
    }
    if block {
        for (attribute, property) in [("width", "text-indent:"), ("height", "margin-top:")] {
            let Some(value) = token(attribute) else {
                continue;
            };
            let numeric = ["em", "pt", "px"]
                .into_iter()
                .find_map(|unit| value.strip_suffix(unit));
            let Ok(length) = numeric.unwrap_or(&value).parse::<f32>() else {
                continue;
            };
            if !(0.0..=10000.0).contains(&length) {
                continue;
            }
            css.push_str(property);
            css.push_str(&value);
            if numeric.is_none() {
                css.push_str("px");
            }
            css.push(';');
        }
    }
    if !css.is_empty() {
        css.push_str(node.attribute("style").unwrap_or_default());
        node.set_attribute("style", css)?;
    }
    Ok(())
}

fn parse_mobi_html(
    doc: &mut Document,
    records: &[&[u8]],
    text: &[u8],
    encoding: u32,
) -> Result<()> {
    let first_image = be32(records[0], 108) as usize;
    let body = add_book_chapter(doc)?;
    let mut stack: Vec<usize> = vec![body];
    let mut at = 0usize;
    let mut section_start = 0usize;
    let mut pending = false;
    let mut skip: Option<String> = None;
    let mut positions: Vec<usize> = Vec::new();
    let mut mark_nodes: Vec<usize> = Vec::new();

    while at < text.len() {
        let begin = at;
        if text[at] != b'<' {
            while at < text.len() && text[at] != b'<' {
                at += 1;
            }
            if skip.is_some() {
                continue;
            }
            if pending && text[begin..at].iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            if pending {
                let new_body = add_book_chapter(doc)?;
                stack.clear();
                stack.push(new_body);
                pending = false;
                section_start = begin;
            }
            let decoded = unescape_mobi(&text[begin..at], encoding)?;
            let parent = *stack.last().unwrap();
            let ch = doc.chapters.len() - 1;
            doc.push_node(Some(parent), Some(ch), NodeKind::Text, None, Some(decoded))?;
            continue;
        }
        if text[at..].starts_with(b"<!--") {
            let Some(rel_end) = text[at + 4..].windows(3).position(|w| w == b"-->") else {
                return Err(Error::format("MOBI malformed HTML or filepos target"));
            };
            at += 4 + rel_end + 3;
            continue;
        }
        at += 1;
        let closing = if at < text.len() && text[at] == b'/' {
            at += 1;
            true
        } else {
            false
        };
        let mut tag = String::new();
        while at < text.len()
            && (text[at].is_ascii_alphanumeric() || text[at] == b':' || text[at] == b'-')
        {
            if tag.len() < 63 {
                tag.push(text[at].to_ascii_lowercase() as char);
            }
            at += 1;
        }
        if tag.is_empty() {
            while at < text.len() && text[at] != b'>' {
                at += 1;
            }
            if at < text.len() {
                at += 1;
            }
            continue;
        }
        if !closing && tag == "mbp:pagebreak" {
            pending = true;
        }
        let mut created = None;
        if let Some(ref s_tag) = skip {
            if closing && &tag == s_tag {
                skip = None;
            }
        } else if matches!(tag.as_str(), "html" | "body" | "mbp:pagebreak") {
            // Ignored wrappers / pagebreaks.
        } else if !closing && matches!(tag.as_str(), "head" | "script" | "style" | "object") {
            skip = Some(tag.clone());
        } else if closing {
            if let Some(pos) = stack
                .iter()
                .rposition(|&idx| doc.nodes[idx].name.as_deref() == Some(tag.as_str()))
                && pos > 0
            {
                stack.truncate(pos);
            }
        } else {
            let is_block = matches!(
                tag.as_str(),
                "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            );
            if is_block && begin.saturating_sub(section_start) > 256 * 1024 {
                pending = true;
            }
            if pending {
                let new_body = add_book_chapter(doc)?;
                stack.clear();
                stack.push(new_body);
                pending = false;
                section_start = begin;
            }
            if is_block
                && stack.len() > 1
                && doc.nodes[*stack.last().unwrap()].name.as_deref() == Some("p")
            {
                stack.pop();
            }
            let parent = *stack.last().unwrap();
            let ch = doc.chapters.len() - 1;
            let n = doc.push_node(
                Some(parent),
                Some(ch),
                NodeKind::from_xml_name(&tag),
                Some(tag.clone()),
                None,
            )?;
            positions.push(begin);
            mark_nodes.push(n);
            created = Some(n);
        }

        let mut self_closing = false;
        while at < text.len() && text[at] != b'>' {
            while at < text.len() && text[at].is_ascii_whitespace() {
                at += 1;
            }
            if at == text.len() || text[at] == b'>' {
                break;
            }
            if text[at] == b'/' {
                self_closing = true;
                at += 1;
                continue;
            }
            let mut key = String::new();
            while at < text.len()
                && !text[at].is_ascii_whitespace()
                && text[at] != b'='
                && text[at] != b'>'
            {
                if key.len() < 63 {
                    key.push(text[at].to_ascii_lowercase() as char);
                }
                at += 1;
            }
            while at < text.len() && text[at].is_ascii_whitespace() {
                at += 1;
            }
            let mut quote = 0u8;
            let start = if at < text.len() && text[at] == b'=' {
                at += 1;
                while at < text.len() && text[at].is_ascii_whitespace() {
                    at += 1;
                }
                if at < text.len() && (text[at] == b'\'' || text[at] == b'"') {
                    quote = text[at];
                    at += 1;
                }
                let s = at;
                while at < text.len()
                    && if quote != 0 {
                        text[at] != quote
                    } else {
                        !text[at].is_ascii_whitespace() && text[at] != b'>'
                    }
                {
                    at += 1;
                }
                s
            } else {
                at
            };
            let val = unescape_mobi(&text[start..at], encoding)
                .map_err(|_| Error::format("MOBI malformed HTML or filepos target"))?;
            if quote != 0 {
                if at == text.len() {
                    return Err(Error::format("MOBI malformed HTML or filepos target"));
                }
                at += 1;
            }
            if let Some(n) = created
                && !key.is_empty()
            {
                doc.nodes[n].set_attribute(&key, val)?;
            }
        }
        if at == text.len() {
            return Err(Error::format("MOBI malformed HTML or filepos target"));
        }
        at += 1;

        let Some(n) = created else {
            continue;
        };
        mobi_presentation(&mut doc.nodes[n], &tag)?;
        if tag == "img"
            && let Some(rec_str) = doc.nodes[n].attribute("recindex").map(str::to_owned)
        {
            let rec_num = parse_ascii_usize(&rec_str)
                .filter(|&v| v > 0)
                .ok_or_else(|| {
                    Error::format("MOBI RECINDEX references a missing or unsupported image record")
                })?;
            if first_image >= records.len() || rec_num > records.len() - first_image {
                return Err(Error::format(
                    "MOBI RECINDEX references a missing or unsupported image record",
                ));
            }
            let r = first_image + rec_num - 1;
            let path = format!("image{r:05}.bin");
            if !doc.resources.iter().any(|res| res.path == path) {
                let p = records[r];
                let mime = if p.len() >= 8 && &p[0..8] == b"\x89PNG\r\n\x1a\n" {
                    "image/png"
                } else if p.len() >= 6 && (&p[0..6] == b"GIF87a" || &p[0..6] == b"GIF89a") {
                    "image/gif"
                } else if p.len() >= 3 && p[0] == 255 && p[1] == 216 && p[2] == 255 {
                    "image/jpeg"
                } else {
                    return Err(Error::format(
                        "MOBI RECINDEX references a missing or unsupported image record",
                    ));
                };
                add_book_resource(doc, &path, mime, p.to_vec())?;
            }
            doc.nodes[n].set_attribute("src", path)?;
        }
        if !self_closing && !matches!(tag.as_str(), "img" | "br" | "hr" | "meta" | "link") {
            if stack.len() >= 255 {
                return Err(Error::limit("MOBI section nesting exceeds limit"));
            }
            stack.push(n);
        }
    }

    // Resolve filepos against original pre-decode byte offsets.
    for i in 0..doc.nodes.len() {
        let Some(pos_str) = doc.nodes[i].attribute("filepos").map(str::to_owned) else {
            continue;
        };
        let offset = parse_ascii_usize(&pos_str)
            .filter(|&o| o < text.len() && !positions.is_empty())
            .ok_or_else(|| Error::format("MOBI malformed HTML or filepos target"))?;
        let lo = positions.partition_point(|&p| p <= offset);
        let mark_idx = lo.saturating_sub(1);
        let target = mark_nodes[mark_idx];
        let id = if let Some(existing) = doc.nodes[target].attribute("id") {
            existing.to_owned()
        } else {
            let generated_id = format!("filepos-{}", positions[mark_idx]);
            doc.nodes[target].set_attribute("id", &generated_id)?;
            generated_id
        };
        let ch = doc.nodes[target].chapter.unwrap_or(0);
        let href = format!("{}#{id}", doc.chapters[ch].path);
        doc.nodes[i].set_attribute("href", href)?;
    }

    build_mobi_navigation(doc, records, &positions, &mark_nodes)?;
    Ok(())
}
