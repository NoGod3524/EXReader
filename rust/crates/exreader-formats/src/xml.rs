// SPDX-License-Identifier: MIT

//! Strict XML parsing and DOM tree construction via `roxmltree`.
//!
//! Rejects DTD internal/external entity declarations (`<!ENTITY`), parameter
//! entities, excessive nesting depth (`> 256`), and oversized attribute lists
//! (`> 256`) while preserving raw text and expanded `URI|local` names.

mod external_subset;

use exreader_core::document::{
    Attribute, Chapter, DocNode, Document, EPUB_NS, MAX_NODE_ATTRIBUTES, MAX_TREE_DEPTH, NodeKind,
    Resource, is_projection_boundary, local_name,
};
use exreader_core::error::{Error, Format, Limits, Result};
use exreader_core::text::has_token;
use roxmltree::{Document as XmlDoc, Node as XmlNode, ParsingOptions};

/// Callback invoked for each element start with its source byte offset and DOM node index.
pub type PositionHook<'a> = &'a mut dyn FnMut(usize, usize) -> Result<()>;

/// Format an expanded XML name (`URI|local` when namespaced, bare local name otherwise).
pub fn expanded_name(ns: Option<&str>, local: &str) -> String {
    match ns {
        Some(uri) if !uri.is_empty() => format!("{uri}|{local}"),
        _ => local.to_owned(),
    }
}

/// Detect legacy `encoding="UTF8"` alias in an XML declaration and normalize it to `"UTF-8"`.
pub fn normalize_xml_utf8_alias(data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let start = if data.starts_with(&[0xef, 0xbb, 0xbf]) {
        3
    } else {
        0
    };
    let head_len = data.len().min(start + 256);
    let head = &data[start..head_len];
    if !head.starts_with(b"<?xml") || head.len() < 6 || !head[5].is_ascii_whitespace() {
        return std::borrow::Cow::Borrowed(data);
    }
    let Some(decl_end) = head.windows(2).position(|w| w == b"?>") else {
        return std::borrow::Cow::Borrowed(data);
    };
    let decl = &head[..decl_end];
    if let Some(pos) = find_bytes_ascii_ci(decl, b"encoding") {
        let mut i = pos + 8;
        while i < decl.len() && decl[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < decl.len() && decl[i] == b'=' {
            i += 1;
            while i < decl.len() && decl[i].is_ascii_whitespace() {
                i += 1;
            }
            if i + 6 <= decl.len()
                && (decl[i] == b'"' || decl[i] == b'\'')
                && decl[i + 5] == decl[i]
                && decl[i + 1..i + 5].eq_ignore_ascii_case(b"utf8")
            {
                let mut patched = Vec::with_capacity(data.len() + 1);
                let insert_at = start + i + 4;
                patched.extend_from_slice(&data[..insert_at]);
                patched.push(b'-');
                patched.extend_from_slice(&data[insert_at..]);
                return std::borrow::Cow::Owned(patched);
            }
        }
    }
    std::borrow::Cow::Borrowed(data)
}

/// Reject any XML input containing `<!ENTITY` or `<!DOCTYPE ... [` declarations
/// (matching Expat's entity declaration rejection in `src/document.c`).
pub fn reject_xml_entities(text: &str) -> Result<()> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            let Some(end) = bytes[i + 4..].windows(3).position(|w| w == b"-->") else {
                return Err(Error::format("Unterminated XML comment"));
            };
            i += 4 + end + 3;
            continue;
        }
        if bytes[i..].starts_with(b"<![CDATA[") {
            let Some(end) = bytes[i + 9..].windows(3).position(|w| w == b"]]>") else {
                return Err(Error::format("Unterminated XML CDATA"));
            };
            i += 9 + end + 3;
            continue;
        }
        if bytes[i..].starts_with(b"<!ENTITY") {
            return Err(Error::format("XML entity declarations are forbidden"));
        }
        if bytes[i..].starts_with(b"<!DOCTYPE") {
            let mut j = i + 9;
            let mut quote = 0u8;
            while j < bytes.len() {
                let b = bytes[j];
                if quote != 0 {
                    if b == quote {
                        quote = 0;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = b;
                } else if b == b'[' {
                    // Reject internal DTD subsets containing entity/attlist declarations.
                    let rest = &bytes[j + 1..];
                    if rest.windows(8).any(|w| w == b"<!ENTITY") {
                        return Err(Error::format("XML entity declarations are forbidden"));
                    }
                    break;
                } else if b == b'>' {
                    break;
                }
                j += 1;
            }
        }
        i += 1;
    }
    Ok(())
}

/// Decode XML bytes to UTF-8 with the encodings of the reference parser: UTF-8,
/// UTF-16 (with or without a BOM), ISO-8859-1 and US-ASCII.
///
/// An unknown declared encoding, a declaration that contradicts the code unit
/// width, and undecodable bytes are all malformed XML (`Status::Format`).
/// Formats with wider legacy support, such as FB2, transcode before this step.
pub fn decode_xml_bytes(data: &[u8]) -> Result<String> {
    if data.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("XML input exceeds 128 MiB"));
    }
    if let Some(big_endian) = xml_utf16_order(data) {
        return decode_xml_utf16(data, big_endian);
    }
    let normalized = normalize_xml_utf8_alias(data);
    let bytes = normalized.as_ref();
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if bytes.contains(&0) {
        return Err(Error::format("NUL is not XML text"));
    }
    let declared = sniff_xml_encoding(&bytes[..bytes.len().min(256)]);
    let known = |name: &str| {
        declared
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case(name))
    };
    if known("ISO-8859-1") {
        return Ok(bytes.iter().map(|&b| char::from(b)).collect());
    }
    if known("US-ASCII") && !bytes.is_ascii() {
        return Err(Error::format("Invalid US-ASCII XML input"));
    }
    if let Some(name) = &declared
        && !known("UTF-8")
        && !known("US-ASCII")
    {
        return Err(Error::format(format!(
            "Unknown or incorrect XML encoding: {name}"
        )));
    }
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| Error::format("Invalid UTF-8 XML input"))
}

/// Byte order of a UTF-16 entity from its BOM or its first markup character.
fn xml_utf16_order(data: &[u8]) -> Option<bool> {
    match data {
        [0xff, 0xfe, ..] | [b'<', 0, ..] => Some(false),
        [0xfe, 0xff, ..] | [0, b'<', ..] => Some(true),
        _ => None,
    }
}

fn decode_xml_utf16(data: &[u8], big_endian: bool) -> Result<String> {
    let (units, []) = data.as_chunks::<2>() else {
        return Err(Error::format("Truncated UTF-16 XML input"));
    };
    let units = units.iter().map(|&u| {
        if big_endian {
            u16::from_be_bytes(u)
        } else {
            u16::from_le_bytes(u)
        }
    });
    let mut out = String::with_capacity(data.len() / 2);
    for (i, ch) in char::decode_utf16(units).enumerate() {
        match ch {
            Ok('\u{feff}') if i == 0 => {}
            Ok('\0') | Err(_) => return Err(Error::format("Invalid UTF-16 XML input")),
            Ok(ch) if ch.len_utf8() > Limits::MAX_TEXT - out.len() => {
                return Err(Error::limit("Decoded XML exceeds limit"));
            }
            Ok(ch) => out.push(ch),
        }
    }
    let order = if big_endian { "UTF-16BE" } else { "UTF-16LE" };
    let head = &out.as_bytes()[..out.len().min(256)];
    if let Some(name) = sniff_xml_encoding(head)
        && !name.eq_ignore_ascii_case("UTF-16")
        && !name.eq_ignore_ascii_case(order)
    {
        return Err(Error::format(format!(
            "Unknown or incorrect XML encoding: {name}"
        )));
    }
    Ok(out)
}

/// Parse XML text strictly using `roxmltree` after rejecting entity declarations.
pub fn parse_xml(text: &str) -> Result<XmlDoc<'_>> {
    reject_xml_entities(text)?;
    let opts = ParsingOptions {
        allow_dtd: true,
        nodes_limit: Limits::MAX_NODES as u32,
        entity_resolver: None,
    };
    XmlDoc::parse_with_options(text, opts).map_err(|err| match err {
        roxmltree::Error::NodesLimitReached => {
            Error::limit(format!("XML node limit exceeded: {err}"))
        }
        _ => Error::format(format!("XML tree rejected: {err}")),
    })
}

/// Parse an XML chapter into `doc` under a new [`NodeKind::Chapter`] root.
pub fn parse_xml_chapter(
    doc: &mut Document,
    data: &[u8],
    resource: usize,
    in_spine: bool,
    linear: bool,
    root_name: &str,
    position: Option<PositionHook<'_>>,
) -> Result<usize> {
    if resource >= doc.resources.len() {
        return Err(Error::argument("Invalid XML tree input"));
    }
    if doc.chapters.len() >= exreader_core::document::MAX_CHAPTERS {
        return Err(Error::limit("Chapter limit exceeded"));
    }
    let mut text = decode_xml_bytes(data)?;
    let utf16 = xml_utf16_order(data);
    // A stripped BOM can cancel out expansion elsewhere in the same chapter.
    let mut map_positions =
        utf16.is_some() || data.starts_with(&[0xef, 0xbb, 0xbf]) || text.len() != data.len();
    let kf8 = doc.format == Format::Mobi && root_name == "html";
    let epub = matches!(doc.format, Format::Epub | Format::EpubText)
        && matches!(root_name, "html" | "ncx")
        && position.is_none();
    if (epub || kf8) && text.contains("<!DOCTYPE") && text.contains('&') {
        reject_xml_entities(&text)?;
        if let Some(filtered) = external_subset::skip_unread_references(&text) {
            text = filtered;
            map_positions = true;
        }
    }
    let xml = parse_xml(&text)?;
    let xml_root = xml.root_element();
    if xml_root.tag_name().name() != root_name {
        return Err(Error::format(format!(
            "XML root <{}> does not match expected <{root_name}>",
            xml_root.tag_name().name()
        )));
    }
    if doc.nodes.is_empty() {
        doc.push_node(None, None, NodeKind::Document, None, None)?;
    }
    let ch_idx = doc.chapters.len();
    let ch_root = doc.push_node(Some(0), Some(ch_idx), NodeKind::Chapter, None, None)?;
    let res = &doc.resources[resource];
    doc.chapters.push(Chapter {
        id: res.id.clone(),
        path: res.path.clone(),
        root: ch_root,
        resource: Some(resource),
        in_spine,
        linear,
    });
    if doc.format == Format::EpubText {
        let mut text = String::new();
        preview_xml_element(xml_root, 0, &mut text)?;
        flush_pending_text(doc, ch_root, ch_idx, &mut text)?;
        return Ok(ch_idx);
    }
    let epub_type_key = format!("{EPUB_NS}type");
    // KF8 links address the original fragment bytes. Decoding, removing a BOM
    // and skipping unresolved references preserve the sequence of literal '<'
    // characters, including those in comments and CDATA.
    let mut starts = (position.is_some() && map_positions).then(|| {
        let marker: &[u8] = match utf16 {
            Some(true) => b"\0<",
            Some(false) => b"<\0",
            None => b"<",
        };
        let raw = data
            .chunks_exact(marker.len())
            .enumerate()
            .filter_map(move |(i, unit)| (unit == marker).then_some(i * marker.len()));
        text.match_indices('<').zip(raw)
    });
    let mut mapped = position.map(|hook| {
        move |offset: usize, node: usize| {
            let at = if let Some(pairs) = &mut starts {
                let Some((_, at)) = pairs.find(|((i, _), _)| *i == offset) else {
                    return Err(Error::format("Missing KF8 source position"));
                };
                at
            } else {
                offset
            };
            hook(at, node)
        }
    });
    copy_xml_element(
        doc,
        xml_root,
        ch_root,
        ch_idx,
        0,
        &epub_type_key,
        &mut mapped.as_mut().map(|callback| callback as PositionHook<'_>),
    )?;
    Ok(ch_idx)
}

/// Parse standalone XML bytes into a single-chapter [`Document`] (`exr_xml_memory_tree`).
pub fn parse_xml_memory_tree(data: &[u8], root_name: &str) -> Result<Document> {
    let mut doc = Document::new_empty(Format::Epub);
    doc.resources.push(Resource {
        id: "source".to_owned(),
        path: "source.xml".to_owned(),
        media_type: "application/xml".to_owned(),
        properties: String::new(),
        data: None,
    });
    parse_xml_chapter(&mut doc, data, 0, true, true, root_name, None)?;
    Ok(doc)
}

fn copy_xml_element(
    doc: &mut Document,
    xml_node: XmlNode<'_, '_>,
    parent: usize,
    chapter: usize,
    depth: usize,
    epub_type_key: &str,
    position: &mut Option<PositionHook<'_>>,
) -> Result<()> {
    if depth >= MAX_TREE_DEPTH {
        return Err(Error::limit("XML nesting depth exceeds 256"));
    }
    let tag = expanded_name(xml_node.tag_name().namespace(), xml_node.tag_name().name());
    let is_media = is_media_element(local_name(&tag));
    let mut kind = NodeKind::from_xml_name(&tag);
    let attrs_iter = xml_node.attributes();
    if attrs_iter.len() > MAX_NODE_ATTRIBUTES {
        return Err(Error::limit("More than 256 node attributes"));
    }
    let mut attributes = Vec::with_capacity(attrs_iter.len());
    for attr in attrs_iter {
        let name = expanded_name(attr.namespace(), attr.name());
        let value = attr.value().to_owned();
        if (name == epub_type_key
            && (has_token(Some(&value), "footnote") || has_token(Some(&value), "endnote")))
            || (name == "role"
                && (has_token(Some(&value), "doc-footnote")
                    || has_token(Some(&value), "doc-endnote")))
        {
            kind = NodeKind::Note;
        }
        attributes.push(Attribute { name, value });
    }
    let node_idx = doc.push_node(Some(parent), Some(chapter), kind, Some(tag), None)?;
    doc.nodes[node_idx].attributes = attributes;
    if doc.format == Format::Epub && is_media {
        // Reserve placeholder slot immediately before children (matching src/document.c).
        doc.push_node(
            Some(node_idx),
            Some(chapter),
            NodeKind::Text,
            None,
            Some(String::new()),
        )?;
    }
    if let Some(hook) = position.as_deref_mut() {
        hook(xml_node.range().start, node_idx)?;
    }
    let mut pending_text = String::new();
    for child in xml_node.children() {
        if child.is_text() {
            if let Some(t) = child.text() {
                pending_text.push_str(t);
            }
        } else if child.is_element() {
            flush_pending_text(doc, node_idx, chapter, &mut pending_text)?;
            copy_xml_element(
                doc,
                child,
                node_idx,
                chapter,
                depth + 1,
                epub_type_key,
                position,
            )?;
        }
    }
    flush_pending_text(doc, node_idx, chapter, &mut pending_text)?;
    Ok(())
}

/// Flatten one element for `Format::EpubText`: a chapter keeps a single text
/// node in which line feeds mark block boundaries only, so source line wrapping
/// becomes ordinary spaces.
fn preview_xml_element(xml_node: XmlNode<'_, '_>, depth: usize, out: &mut String) -> Result<()> {
    if depth >= MAX_TREE_DEPTH {
        return Err(Error::limit("XML nesting depth exceeds 256"));
    }
    if xml_node.attributes().len() > MAX_NODE_ATTRIBUTES {
        return Err(Error::limit("More than 256 node attributes"));
    }
    let tag = xml_node.tag_name().name();
    let hidden = matches!(tag, "head" | "script" | "style" | "template" | "object")
        || xml_node
            .attributes()
            .any(|a| a.namespace().is_none() && a.name() == "hidden");
    let boundary = is_projection_boundary(NodeKind::from_xml_name(tag), tag);
    let end_block = |out: &mut String| {
        if boundary && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    };
    if !hidden {
        end_block(out);
    }
    for child in xml_node.children() {
        if child.is_element() {
            // Hidden content is still checked against the structural limits.
            let mut ignored = String::new();
            let target = if hidden { &mut ignored } else { &mut *out };
            preview_xml_element(child, depth + 1, target)?;
        } else if let Some(text) = child.text().filter(|_| child.is_text() && !hidden) {
            if text.len() > Limits::MAX_TEXT.saturating_sub(out.len()) {
                return Err(Error::limit("Preview text exceeds limit"));
            }
            out.extend(text.chars().map(|c| match c {
                '\n' | '\r' => ' ',
                other => other,
            }));
        }
    }
    if !hidden {
        end_block(out);
    }
    Ok(())
}

fn flush_pending_text(
    doc: &mut Document,
    parent: usize,
    chapter: usize,
    buf: &mut String,
) -> Result<()> {
    if buf.is_empty() {
        return Ok(());
    }
    let text = std::mem::take(buf);
    doc.push_node(
        Some(parent),
        Some(chapter),
        NodeKind::Text,
        None,
        Some(text),
    )?;
    Ok(())
}

/// Return `true` for XHTML media element local names (`exr_media_element`).
pub fn is_media_element(local: &str) -> bool {
    matches!(local, "audio" | "video" | "object" | "embed")
}

/// Extract `encoding="..."` value from an XML declaration prefix, if present.
pub fn sniff_xml_encoding(head: &[u8]) -> Option<String> {
    if !head.starts_with(b"<?xml") {
        return None;
    }
    let end = head.windows(2).position(|w| w == b"?>")?;
    let decl = &head[..end];
    let pos = find_bytes_ascii_ci(decl, b"encoding")?;
    let mut i = pos + 8;
    while i < decl.len() && decl[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= decl.len() || decl[i] != b'=' {
        return None;
    }
    i += 1;
    while i < decl.len() && decl[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= decl.len() || (decl[i] != b'"' && decl[i] != b'\'') {
        return None;
    }
    let quote = decl[i];
    i += 1;
    let start = i;
    while i < decl.len() && decl[i] != quote {
        i += 1;
    }
    if i >= decl.len() {
        return None;
    }
    std::str::from_utf8(&decl[start..i]).ok().map(str::to_owned)
}

fn find_bytes_ascii_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

/// Concatenate all descendant text nodes of an XML element in document order.
///
/// Only text nodes contribute content: unlike `Node::text()`, element and
/// comment nodes are not treated as text, so each character is counted once
/// while mixed inline content and intentional repetition are preserved.
pub fn xml_child_text(node: XmlNode<'_, '_>) -> String {
    let mut out = String::new();
    for ch in node.descendants().filter(XmlNode::is_text) {
        if let Some(t) = ch.text() {
            out.push_str(t);
        }
    }
    out
}

/// Validate a node reference tree is strictly valid XML when serialized.
pub fn validate_xml_bytes(data: &[u8]) -> Result<()> {
    let s = std::str::from_utf8(data).map_err(|_| Error::format("Serialized XML is not UTF-8"))?;
    let _ = parse_xml(s)?;
    Ok(())
}

/// Return borrowed `DocNode` slice helper (re-exported for format decoders).
pub fn clone_subtree(
    dst: &mut Document,
    src: &Document,
    at: usize,
    parent: Option<usize>,
    chapter: Option<usize>,
    depth: usize,
) -> Result<usize> {
    if depth > 254 {
        return Err(Error::limit("Tree cloning exceeds depth limit"));
    }
    let v = &src.nodes[at];
    let idx = dst.push_node(parent, chapter, v.kind, v.name.clone(), v.text.clone())?;
    dst.nodes[idx].attributes.clone_from(&v.attributes);
    let mut child = v.first_child;
    while let Some(c) = child {
        clone_subtree(dst, src, c, Some(idx), chapter, depth + 1)?;
        child = src.nodes[c].next_sibling;
    }
    Ok(idx)
}

/// Unused import guard for `DocNode` in callers.
pub type XmlDocNode = DocNode;
