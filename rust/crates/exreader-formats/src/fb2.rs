// SPDX-License-Identifier: MIT

//! FictionBook 2 (`.fb2`) and compressed FBZ (`.fbz` / `.zip` / gzip) parser
//! mirroring `src/fb2.c` and `src/book.c`.

use std::collections::BTreeMap;
use std::io::Cursor;

use exreader_core::document::{
    Chapter, Document, MAX_RESOURCE_BYTES, MAX_RESOURCES, NodeKind, Resource, XHTML_NS, XLINK_NS,
    local_name,
};
use exreader_core::error::{Error, Format, Limits, Result};
use exreader_core::text::{MetadataEntry, uri_decode};
use flate2::read::GzDecoder;

use crate::archive::{open_zip, read_bounded, read_zip_index};
use crate::xml::{parse_xml_memory_tree, sniff_xml_encoding};

const FB2_NS: &str = "http://www.gribuser.ru/xml/fictionbook/2.0|";

/// Decode FB2 XML, ZIP-wrapped FBZ, or gzip-wrapped FBZ into a structured [`Document`].
pub fn parse_fb2(data: &[u8]) -> Result<Document> {
    if data.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("Input exceeds 128 MiB limit"));
    }
    if data.starts_with(b"PK\x03\x04") {
        return parse_fbz_zip(data);
    }
    if data.starts_with(&[0x1f, 0x8b]) {
        let decoded = read_bounded(
            GzDecoder::new(Cursor::new(data)),
            Limits::MAX_INPUT as usize,
            "FBZ gzip stream",
        )?;
        return parse_fb2_encoded(&decoded);
    }
    parse_fb2_encoded(data)
}

fn parse_fbz_zip(data: &[u8]) -> Result<Document> {
    let mut zip = open_zip(data)?;
    let mut fb2_index: Option<usize> = None;
    for i in 0..zip.len() {
        let entry = zip
            .by_index_raw(i)
            .map_err(|_| Error::format("FB2_ZIP: invalid ZIP directory"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name();
        if name
            .as_bytes()
            .last_chunk::<4>()
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".fb2"))
        {
            if fb2_index.is_some() {
                return Err(Error::format(
                    "FB2_ZIP: requires one readable .fb2 member within the input limit",
                ));
            }
            if entry.encrypted() {
                return Err(Error::unsupported("FB2_ZIP: encrypted member unsupported"));
            }
            fb2_index = Some(i);
        }
    }
    let Some(idx) = fb2_index else {
        return Err(Error::format(
            "FB2_ZIP: requires one readable .fb2 member within the input limit",
        ));
    };
    let mut total = 0usize;
    let (_, xml_bytes) = read_zip_index(
        &mut zip,
        idx,
        Limits::MAX_INPUT as usize,
        &mut total,
        Limits::MAX_INPUT as usize,
    )?;
    parse_fb2_encoded(&xml_bytes)
}

fn parse_fb2_encoded(data: &[u8]) -> Result<Document> {
    if data.starts_with(b"<?xml") {
        let head = &data[..data.len().min(512)];
        let Some(decl_end) = head.windows(2).position(|w| w == b"?>") else {
            return Err(Error::format("FB2_ENCODING: oversized XML declaration"));
        };
        if let Some(enc) = sniff_xml_encoding(&head[..decl_end + 2])
            && (enc.eq_ignore_ascii_case("windows-1251") || enc.eq_ignore_ascii_case("cp1251"))
        {
            let utf8 = decode_fb2_cp1251(data, decl_end + 2)?;
            return parse_fb2_xml(utf8.as_bytes());
        }
    }
    parse_fb2_xml(data)
}

fn decode_fb2_cp1251(data: &[u8], decl_end: usize) -> Result<String> {
    const CP1251: [u16; 128] = [
        0x402, 0x403, 0x201a, 0x453, 0x201e, 0x2026, 0x2020, 0x2021, 0x20ac, 0x2030, 0x409, 0x2039,
        0x40a, 0x40c, 0x40b, 0x40f, 0x452, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014,
        0x000, 0x2122, 0x459, 0x203a, 0x45a, 0x45c, 0x45b, 0x45f, 0x0a0, 0x40e, 0x45e, 0x408,
        0x0a4, 0x490, 0x0a6, 0x0a7, 0x401, 0x0a9, 0x404, 0x0ab, 0x0ac, 0x0ad, 0x0ae, 0x407, 0x0b0,
        0x0b1, 0x406, 0x456, 0x491, 0x0b5, 0x0b6, 0x0b7, 0x451, 0x2116, 0x454, 0x0bb, 0x458, 0x405,
        0x455, 0x457, 0x410, 0x411, 0x412, 0x413, 0x414, 0x415, 0x416, 0x417, 0x418, 0x419, 0x41a,
        0x41b, 0x41c, 0x41d, 0x41e, 0x41f, 0x420, 0x421, 0x422, 0x423, 0x424, 0x425, 0x426, 0x427,
        0x428, 0x429, 0x42a, 0x42b, 0x42c, 0x42d, 0x42e, 0x42f, 0x430, 0x431, 0x432, 0x433, 0x434,
        0x435, 0x436, 0x437, 0x438, 0x439, 0x43a, 0x43b, 0x43c, 0x43d, 0x43e, 0x43f, 0x440, 0x441,
        0x442, 0x443, 0x444, 0x445, 0x446, 0x447, 0x448, 0x449, 0x44a, 0x44b, 0x44c, 0x44d, 0x44e,
        0x44f,
    ];
    let decl_str = std::str::from_utf8(&data[..decl_end])
        .map_err(|_| Error::encoding("FB2_ENCODING: invalid XML declaration"))?;
    let decl_lower = decl_str.to_ascii_lowercase();
    let enc_pos = decl_lower
        .find("encoding")
        .ok_or_else(|| Error::encoding("FB2_ENCODING: missing encoding"))?;
    let after_eq = decl_lower[enc_pos + 8..]
        .trim_start_matches(|c: char| c.is_ascii_whitespace())
        .strip_prefix('=')
        .ok_or_else(|| Error::encoding("FB2_ENCODING: malformed encoding"))?;
    let after_ws = after_eq.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let quote = after_ws
        .chars()
        .next()
        .filter(|&c| c == '"' || c == '\'')
        .ok_or_else(|| Error::encoding("FB2_ENCODING: malformed encoding quote"))?;
    let val_start = decl_str.len() - after_ws.len() + 1;
    let val_len = decl_str[val_start..]
        .find(quote)
        .ok_or_else(|| Error::encoding("FB2_ENCODING: unterminated encoding"))?;
    let mut out = String::with_capacity(data.len() * 2);
    out.push_str(&decl_str[..val_start]);
    out.push_str("UTF-8");
    out.push_str(&decl_str[val_start + val_len..decl_end]);
    for &b in &data[decl_end..] {
        let cp = if b < 128 {
            u32::from(b)
        } else {
            let mapped = CP1251[(b - 128) as usize];
            if mapped == 0 {
                return Err(Error::encoding("FB2_ENCODING: undefined windows-1251 byte"));
            }
            u32::from(mapped)
        };
        let ch = char::from_u32(cp).ok_or_else(|| Error::encoding("Invalid scalar"))?;
        if out.len() + ch.len_utf8() > Limits::MAX_TEXT {
            return Err(Error::limit("FB2 decoded XML exceeds text limit"));
        }
        out.push(ch);
    }
    Ok(out)
}

fn is_fb2_vocab(name: Option<&str>) -> bool {
    let Some(name) = name else {
        return false;
    };
    !name.contains('|') || name.starts_with(FB2_NS)
}

fn child_named(src: &Document, parent: usize, wanted: &str) -> Option<usize> {
    let mut cur = src.nodes[parent].first_child;
    while let Some(idx) = cur {
        let n = &src.nodes[idx];
        if is_fb2_vocab(n.name.as_deref()) && n.name.as_deref().map(local_name) == Some(wanted) {
            return Some(idx);
        }
        cur = n.next_sibling;
    }
    None
}

fn decode_strict_base64(src: &Document, node: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut quad = [0u8; 4];
    let mut used = 0usize;
    let mut ended = false;
    let mut child = src.nodes[node].first_child;
    while let Some(c) = child {
        let v = &src.nodes[c];
        if v.kind != NodeKind::Text {
            return Err(Error::format("FB2 binary must contain base64 text"));
        }
        for b in v.text.as_deref().unwrap_or("").bytes() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                continue;
            }
            let val = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => 64,
                _ => return Err(Error::format("Invalid FB2 base64 encoding")),
            };
            if ended {
                return Err(Error::format("Invalid FB2 base64 encoding"));
            }
            quad[used] = val;
            used += 1;
            if used != 4 {
                continue;
            }
            if quad[0] >= 64
                || quad[1] >= 64
                || (quad[2] == 64 && quad[3] != 64)
                || (quad[2] == 64 && (quad[1] & 15) != 0)
                || (quad[3] == 64 && quad[2] != 64 && (quad[2] & 3) != 0)
            {
                return Err(Error::format("Invalid FB2 base64 encoding"));
            }
            let bytes = [
                (quad[0] << 2) | (quad[1] >> 4),
                (quad[1] << 4) | (quad[2] >> 2),
                (quad[2] << 6) | quad[3],
            ];
            let emit = if quad[2] == 64 {
                1
            } else if quad[3] == 64 {
                2
            } else {
                3
            };
            if emit > MAX_RESOURCE_BYTES.saturating_sub(out.len()) {
                return Err(Error::limit("FB2 binary exceeds 32 MiB limit"));
            }
            out.extend_from_slice(&bytes[..emit]);
            ended = quad[3] == 64;
            used = 0;
        }
        child = v.next_sibling;
    }
    if used != 0 {
        return Err(Error::format("Invalid FB2 base64 encoding"));
    }
    Ok(out)
}

fn find_binary(binaries: &BTreeMap<String, usize>, href: &str) -> Option<usize> {
    let id = uri_decode(href.strip_prefix('#')?)?;
    binaries.get(&id).copied()
}

fn parse_fb2_xml(data: &[u8]) -> Result<Document> {
    let source = parse_xml_memory_tree(data, "FictionBook")?;
    let root = source.nodes[source.chapters[0].root]
        .first_child
        .ok_or_else(|| Error::format("FB2 missing root element"))?;
    if !is_fb2_vocab(source.nodes[root].name.as_deref()) {
        return Err(Error::format("FB2 root uses unsupported namespace"));
    }
    let mut doc = Document::new_empty(Format::Fb2);
    let mut binaries: BTreeMap<String, usize> = BTreeMap::new();

    // Decode all <binary> resources.
    let mut child = source.nodes[root].first_child;
    while let Some(idx) = child {
        let v = &source.nodes[idx];
        if is_fb2_vocab(v.name.as_deref()) && v.name.as_deref().map(local_name) == Some("binary") {
            if doc.resources.len() >= MAX_RESOURCES - 4 {
                return Err(Error::limit("FB2 binary resource limit exceeded"));
            }
            let id = v
                .attribute("id")
                .filter(|s| !s.is_empty() && s.len() <= 2046)
                .ok_or_else(|| Error::format("FB2 binary needs a unique ID"))?;
            let media = v
                .attribute("content-type")
                .filter(|s| !s.is_empty())
                .unwrap_or("application/octet-stream");
            let decoded = decode_strict_base64(&source, idx)?;
            let res_idx = doc.resources.len();
            if binaries.insert(id.to_owned(), res_idx).is_some() {
                return Err(Error::format("Duplicate FB2 binary ID"));
            }
            doc.resources.push(Resource {
                id: id.to_owned(),
                path: format!("assets/binary-{res_idx}.bin"),
                media_type: media.to_owned(),
                properties: String::new(),
                data: Some(decoded),
            });
        }
        child = v.next_sibling;
    }

    // Extract metadata & coverpage.
    let xlink_href_key = format!("{XLINK_NS}href");
    if let Some(desc) = child_named(&source, root, "description")
        && let Some(info) = child_named(&source, desc, "title-info")
    {
        if let Some(t) = child_named(&source, info, "book-title") {
            doc.title = source.raw_text_of(t)?;
            if !doc.title.is_empty() {
                doc.metadata.push(MetadataEntry::new(
                    "http://purl.org/dc/terms/title",
                    doc.title.clone(),
                ));
            }
        }
        if let Some(l) = child_named(&source, info, "lang") {
            let lang = source.raw_text_of(l)?;
            let trimmed = lang.trim();
            if !trimmed.is_empty() {
                doc.language = Some(trimmed.to_owned());
                doc.metadata.push(MetadataEntry::new(
                    "http://purl.org/dc/terms/language",
                    trimmed.to_owned(),
                ));
            }
        }
        if let Some(cover) = child_named(&source, info, "coverpage")
            && let Some(img) = child_named(&source, cover, "image")
            && let Some(href) = source.nodes[img]
                .attribute(&xlink_href_key)
                .or_else(|| source.nodes[img].attribute("href"))
        {
            if let Some(res_idx) = find_binary(&binaries, href) {
                "cover-image".clone_into(&mut doc.resources[res_idx].properties);
            } else if href.starts_with('#') {
                return Err(Error::format("FB2 cover refers to a missing binary"));
            }
        }
    }

    let doc_root = doc.push_node(None, None, NodeKind::Document, None, None)?;
    let ch_root = doc.push_node(Some(doc_root), Some(0), NodeKind::Chapter, None, None)?;
    doc.chapters.push(Chapter {
        id: "main".to_owned(),
        path: "book.xhtml".to_owned(),
        root: ch_root,
        resource: None,
        in_spine: true,
        linear: true,
    });
    let html = doc.push_node(
        Some(ch_root),
        Some(0),
        NodeKind::Element,
        Some(format!("{XHTML_NS}html")),
        None,
    )?;
    let head = doc.push_node(
        Some(html),
        Some(0),
        NodeKind::Element,
        Some(format!("{XHTML_NS}head")),
        None,
    )?;
    let title_el = doc.push_node(
        Some(head),
        Some(0),
        NodeKind::Element,
        Some(format!("{XHTML_NS}title")),
        None,
    )?;
    if !doc.title.is_empty() {
        let title_text = doc.title.clone();
        doc.push_node(
            Some(title_el),
            Some(0),
            NodeKind::Text,
            None,
            Some(title_text),
        )?;
    }

    // Copy <stylesheet> elements into <head>.
    let mut cur = source.nodes[root].first_child;
    while let Some(idx) = cur {
        let v = &source.nodes[idx];
        if is_fb2_vocab(v.name.as_deref())
            && v.name.as_deref().map(local_name) == Some("stylesheet")
        {
            let style = doc.push_node(
                Some(head),
                Some(0),
                NodeKind::Element,
                Some(format!("{XHTML_NS}style")),
                None,
            )?;
            let mut c = v.first_child;
            while let Some(ci) = c {
                copy_fb2_node(
                    &mut doc,
                    &source,
                    &binaries,
                    style,
                    ci,
                    false,
                    false,
                    0,
                    &xlink_href_key,
                )?;
                c = source.nodes[ci].next_sibling;
            }
        }
        cur = v.next_sibling;
    }

    let body = doc.push_node(
        Some(html),
        Some(0),
        NodeKind::Element,
        Some(format!("{XHTML_NS}body")),
        None,
    )?;
    let mut bodies = 0usize;
    let mut cur = source.nodes[root].first_child;
    while let Some(idx) = cur {
        let v = &source.nodes[idx];
        if is_fb2_vocab(v.name.as_deref()) && v.name.as_deref().map(local_name) == Some("body") {
            copy_fb2_node(
                &mut doc,
                &source,
                &binaries,
                body,
                idx,
                false,
                false,
                0,
                &xlink_href_key,
            )?;
            bodies += 1;
        }
        cur = v.next_sibling;
    }
    if bodies == 0 {
        return Err(Error::format("FB2 has no body"));
    }
    doc.finish_projection()?;
    if doc.blocks().is_empty() && doc.resources.is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    Ok(doc)
}

#[allow(clippy::too_many_arguments)]
fn copy_fb2_node(
    doc: &mut Document,
    src: &Document,
    binaries: &BTreeMap<String, usize>,
    parent: usize,
    node_idx: usize,
    mut heading: bool,
    mut notes: bool,
    depth: usize,
    xlink_href_key: &str,
) -> Result<()> {
    if depth > 252 {
        return Err(Error::limit("FB2 nesting depth exceeds limit"));
    }
    let v = &src.nodes[node_idx];
    if v.kind == NodeKind::Text {
        doc.push_node(Some(parent), Some(0), NodeKind::Text, None, v.text.clone())?;
        return Ok(());
    }
    let tag = v.name.as_deref().map_or("", local_name);
    let mut kind = v.kind;
    let vocab = is_fb2_vocab(v.name.as_deref());
    let at = if vocab {
        let mapped = match tag {
            "title" => {
                kind = NodeKind::Section;
                heading = true;
                "section"
            }
            "p" | "v" | "text-author" => {
                if heading {
                    kind = NodeKind::Heading;
                    "h1"
                } else {
                    kind = NodeKind::Paragraph;
                    "p"
                }
            }
            "subtitle" => {
                kind = NodeKind::Heading;
                "h2"
            }
            "emphasis" => "em",
            "strikethrough" => "s",
            "empty-line" => {
                kind = NodeKind::Break;
                "br"
            }
            "image" => {
                kind = NodeKind::Image;
                "img"
            }
            "epigraph" | "cite" => {
                kind = NodeKind::Section;
                "blockquote"
            }
            "body" | "poem" | "stanza" => {
                kind = NodeKind::Section;
                "section"
            }
            "style" => "span",
            other => other,
        };
        if tag == "body"
            && let Some(name) = v.attribute("name")
            && (name == "notes" || name == "comments")
        {
            notes = true;
        }
        if notes && tag == "section" {
            kind = NodeKind::Note;
        }
        doc.push_node(
            Some(parent),
            Some(0),
            kind,
            Some(format!("{XHTML_NS}{mapped}")),
            None,
        )?
    } else {
        doc.push_node(Some(parent), Some(0), kind, v.name.clone(), None)?
    };
    for attr in &v.attributes {
        doc.nodes[at].set_attribute(&attr.name, attr.value.clone())?;
    }
    if vocab && tag == "section" {
        doc.nodes[at].set_attribute("data-fb2-section", "1")?;
    }
    if vocab
        && tag == "title"
        && let Some(p) = v.parent
        && src.nodes[p].name.as_deref().map(local_name) == Some("section")
    {
        let mut level = 0usize;
        let mut anc = Some(p);
        while let Some(ai) = anc {
            if src.nodes[ai].name.as_deref().map(local_name) == Some("section") {
                level += 1;
            }
            anc = src.nodes[ai].parent;
        }
        doc.nodes[at].set_attribute("data-fb2-title", level.to_string())?;
    }
    if notes && kind == NodeKind::Note {
        doc.nodes[at].set_attribute("role", "doc-footnote")?;
    }
    let href = v.attribute(xlink_href_key).or_else(|| v.attribute("href"));
    if vocab
        && tag == "image"
        && let Some(href) = href
    {
        let bin = find_binary(binaries, href);
        if bin.is_none() && href.starts_with('#') {
            return Err(Error::format("FB2 image refers to a missing binary"));
        }
        let target = match bin {
            Some(ri) => doc.resources[ri].path.clone(),
            None => href.to_owned(),
        };
        doc.nodes[at].set_attribute("src", target)?;
    } else if vocab
        && tag == "a"
        && let Some(href) = href
    {
        doc.nodes[at].set_attribute("href", href.to_owned())?;
        if v.attribute("type") == Some("note") {
            doc.nodes[at].set_attribute("role", "doc-noteref")?;
        }
    }
    if vocab
        && tag == "style"
        && let Some(cls) = v.attribute("name")
    {
        doc.nodes[at].set_attribute("class", cls.to_owned())?;
    }
    let mut child = v.first_child;
    while let Some(ci) = child {
        copy_fb2_node(
            doc,
            src,
            binaries,
            at,
            ci,
            heading,
            notes,
            depth + 1,
            xlink_href_key,
        )?;
        child = src.nodes[ci].next_sibling;
    }
    Ok(())
}
