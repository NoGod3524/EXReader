// SPDX-License-Identifier: MIT

//! HTML / XHTML ingestion built on `scraper` (html5ever) with encoding detection
//! via `encoding_rs` and strict handling of raw-text `<script>`/`<style>`/`<head>`/`<object>`.

use exreader_core::document::{
    Attribute, Chapter, Document, EPUB_NS, MAX_NODE_ATTRIBUTES, MAX_TREE_DEPTH, NodeKind, XHTML_NS,
};
use exreader_core::error::{Error, Format, Limits, Result};
use exreader_core::text::{decode_text, has_token};
use scraper::{Html, Node};

use crate::xml::{parse_xml_chapter, sniff_xml_encoding};

/// Decode HTML or XHTML bytes into a structured [`Document`].
///
/// Well-formed XHTML carrying an XML declaration or XHTML root namespace is
/// parsed with strict XML semantics (rejecting forbidden entity declarations);
/// HTML documents are parsed via HTML5 (`scraper`).
pub fn parse_html(data: &[u8]) -> Result<Document> {
    if data.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("Input exceeds 128 MiB limit"));
    }
    if data.is_empty() {
        return Err(Error::argument("Empty HTML input"));
    }
    // Check if the payload is strict XHTML (`<?xml ...` or xmlns=".../xhtml").
    if looks_like_xhtml(data)
        && let Ok(doc) = parse_strict_xhtml(data)
    {
        return Ok(doc);
    }
    let decoded = decode_html_bytes(data)?;
    let sanitized = strip_head_stray_text(&decoded);
    let parsed = Html::parse_document(&sanitized);
    let mut doc = Document::new_html();
    let doc_root = doc.push_node(None, None, NodeKind::Document, None, None)?;
    let ch_root = doc.push_node(Some(doc_root), Some(0), NodeKind::Chapter, None, None)?;
    doc.chapters.push(Chapter {
        id: "main".to_owned(),
        path: "index.html".to_owned(),
        root: ch_root,
        resource: None,
        in_spine: true,
        linear: true,
    });
    let epub_type_key = format!("{EPUB_NS}type");
    let root_node = parsed.root_element();
    copy_html_element(&mut doc, root_node, ch_root, 0, 0, &epub_type_key)?;
    if let Some(title) = extract_html_title(&Html::parse_document(&decoded)) {
        doc.title = title;
    }
    if let Some(lang) = root_node
        .value()
        .attr("lang")
        .or_else(|| root_node.value().attr("xml:lang"))
        .filter(|s| !s.is_empty())
    {
        doc.language = Some(lang.to_owned());
    }
    doc.finish_projection()?;
    if doc.blocks().is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    Ok(doc)
}

fn looks_like_xhtml(data: &[u8]) -> bool {
    let head = &data[..data.len().min(512)];
    let trimmed = head
        .strip_prefix(&[0xef, 0xbb, 0xbf])
        .unwrap_or(head)
        .trim_ascii_start();
    trimmed.starts_with(b"<?xml")
        && trimmed
            .windows(b"http://www.w3.org/1999/xhtml".len())
            .any(|w| w == b"http://www.w3.org/1999/xhtml")
}

fn parse_strict_xhtml(data: &[u8]) -> Result<Document> {
    let mut doc = Document::new_html();
    doc.resources.push(exreader_core::document::Resource {
        id: "main".to_owned(),
        path: "index.xhtml".to_owned(),
        media_type: "application/xhtml+xml".to_owned(),
        properties: String::new(),
        data: None,
    });
    parse_xml_chapter(&mut doc, data, 0, true, true, "html", None)?;
    // Capture <title> and lang on <html>.
    for node in &doc.nodes {
        if node.html_tag(Format::Html) == "title"
            && let Ok(t) = doc.raw_text_of(
                doc.nodes
                    .iter()
                    .position(|x| std::ptr::eq(x, node))
                    .unwrap_or(0),
            )
            && !t.trim().is_empty()
        {
            t.trim().clone_into(&mut doc.title);
            break;
        }
    }
    for node in &doc.nodes {
        if node.html_tag(Format::Html) == "html" {
            if let Some(lang) = node
                .attribute("lang")
                .or_else(|| node.attribute("http://www.w3.org/XML/1998/namespace|lang"))
                .filter(|s| !s.is_empty())
            {
                doc.language = Some(lang.to_owned());
            }
            break;
        }
    }
    doc.finish_projection()?;
    if doc.blocks().is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    Ok(doc)
}

fn decode_html_bytes(data: &[u8]) -> Result<String> {
    if data.starts_with(&[0xff, 0xfe])
        || data.starts_with(&[0xfe, 0xff])
        || data.starts_with(&[0xef, 0xbb, 0xbf])
    {
        return decode_text(data);
    }
    if let Ok(s) = std::str::from_utf8(data) {
        if s.contains('\0') {
            return Err(Error::encoding("NUL is not text"));
        }
        return Ok(s.to_owned());
    }
    let head = &data[..data.len().min(2048)];
    let label = sniff_xml_encoding(head).or_else(|| sniff_meta_charset(head));
    if let Some(enc_label) = label
        && let Some(enc) = encoding_rs::Encoding::for_label(enc_label.as_bytes())
    {
        let (cow, _, _) = enc.decode(data);
        if cow.contains('\0') {
            return Err(Error::encoding("NUL is not text"));
        }
        return Ok(cow.into_owned());
    }
    Err(Error::encoding(
        "Invalid UTF-8; use UTF-8, BOM-marked UTF-16, or declare charset",
    ))
}

fn sniff_meta_charset(head: &[u8]) -> Option<String> {
    let lower = String::from_utf8_lossy(head).to_ascii_lowercase();
    if let Some(pos) = lower.find("charset=") {
        let rest = lower[pos + 8..].trim_start_matches(['"', '\'', ' ']);
        let end = rest
            .find(['"', '\'', ';', ' ', '>', '\r', '\n'])
            .unwrap_or(rest.len());
        let label = &rest[..end];
        if !label.is_empty() {
            return Some(label.to_owned());
        }
    }
    None
}

fn strip_head_stray_text(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut in_head = false;
    let mut raw_tag: Option<&'static [u8]> = None;
    while i < bytes.len() {
        if let Some(rt) = raw_tag {
            if bytes[i..].starts_with(b"</") {
                let after = &bytes[i + 2..];
                if after.len() > rt.len()
                    && after[..rt.len()].eq_ignore_ascii_case(rt)
                    && matches!(
                        after[rt.len()],
                        b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | b'/' | b'>'
                    )
                {
                    let end = after[rt.len()..]
                        .iter()
                        .position(|&b| b == b'>')
                        .map_or(bytes.len(), |p| i + 2 + rt.len() + p + 1);
                    if !in_head {
                        out.push_str(&input[i..end]);
                    }
                    i = end;
                    raw_tag = None;
                    continue;
                }
            }
            let ch = input[i..].chars().next().unwrap();
            if !in_head {
                out.push(ch);
            }
            i += ch.len_utf8();
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            let end = bytes[i + 4..]
                .windows(3)
                .position(|w| w == b"-->")
                .map_or(bytes.len(), |p| i + 4 + p + 3);
            if !in_head {
                out.push_str(&input[i..end]);
            }
            i = end;
            continue;
        }
        if bytes[i] == b'<'
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'/')
        {
            let closing = bytes[i + 1] == b'/';
            let name_start = i + 1 + usize::from(closing);
            let mut name_end = name_start;
            while name_end < bytes.len()
                && (bytes[name_end].is_ascii_alphanumeric()
                    || bytes[name_end] == b':'
                    || bytes[name_end] == b'-')
            {
                name_end += 1;
            }
            let name = &bytes[name_start..name_end];
            let mut j = name_end;
            let mut quote = 0u8;
            while j < bytes.len() {
                let b = bytes[j];
                if quote != 0 {
                    if b == quote {
                        quote = 0;
                    }
                } else if b == b'\'' || b == b'"' {
                    quote = b;
                } else if b == b'>' {
                    j += 1;
                    break;
                }
                j += 1;
            }
            if !closing && name.eq_ignore_ascii_case(b"script") {
                raw_tag = Some(b"script");
            } else if !closing && name.eq_ignore_ascii_case(b"style") {
                raw_tag = Some(b"style");
            }
            if !in_head && !closing && name.eq_ignore_ascii_case(b"head") {
                in_head = true;
                i = j;
                continue;
            }
            if in_head && closing && name.eq_ignore_ascii_case(b"head") {
                in_head = false;
                i = j;
                continue;
            }
            if !in_head {
                out.push_str(&input[i..j]);
            }
            i = j;
            continue;
        }
        // The SDK reads this entity as an ordinary space.
        let (ch, len) = if bytes[i..].starts_with(b"&nbsp;") {
            (' ', 6)
        } else {
            let ch = input[i..].chars().next().unwrap();
            (ch, ch.len_utf8())
        };
        if !in_head {
            out.push(ch);
        }
        i += len;
    }
    out
}

fn extract_html_title(html: &Html) -> Option<String> {
    let sel = scraper::Selector::parse("head title").ok()?;
    let el = html.select(&sel).next()?;
    let text: String = el.text().collect();
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn copy_html_element(
    doc: &mut Document,
    el_ref: scraper::ElementRef<'_>,
    parent: usize,
    chapter: usize,
    depth: usize,
    epub_type_key: &str,
) -> Result<()> {
    if depth >= MAX_TREE_DEPTH {
        return Err(Error::limit("HTML nesting depth exceeds 256"));
    }
    let elem = el_ref.value();
    let local = elem.name();
    let expanded = format!("{XHTML_NS}{local}");
    let mut kind = NodeKind::from_xml_name(local);
    let mut attributes = Vec::new();
    for (k, v) in elem.attrs() {
        if attributes.len() >= MAX_NODE_ATTRIBUTES {
            return Err(Error::limit("More than 256 node attributes"));
        }
        let name = if k == "epub:type" {
            epub_type_key.to_owned()
        } else {
            k.to_owned()
        };
        if (name == epub_type_key
            && (has_token(Some(v), "footnote") || has_token(Some(v), "endnote")))
            || (name == "role"
                && (has_token(Some(v), "doc-footnote") || has_token(Some(v), "doc-endnote")))
        {
            kind = NodeKind::Note;
        }
        attributes.push(Attribute {
            name,
            value: v.to_owned(),
        });
    }
    let idx = doc.push_node(Some(parent), Some(chapter), kind, Some(expanded), None)?;
    doc.nodes[idx].attributes = attributes;
    let mut pending = String::new();
    for child in el_ref.children() {
        match child.value() {
            Node::Text(t) => pending.push_str(t),
            Node::Element(_) => {
                if !pending.is_empty() {
                    let text = std::mem::take(&mut pending);
                    doc.push_node(Some(idx), Some(chapter), NodeKind::Text, None, Some(text))?;
                }
                if let Some(child_el) = scraper::ElementRef::wrap(child) {
                    copy_html_element(doc, child_el, idx, chapter, depth + 1, epub_type_key)?;
                }
            }
            _ => {}
        }
    }
    if !pending.is_empty() {
        doc.push_node(
            Some(idx),
            Some(chapter),
            NodeKind::Text,
            None,
            Some(pending),
        )?;
    }
    Ok(())
}
