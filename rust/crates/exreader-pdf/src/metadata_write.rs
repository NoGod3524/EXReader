// SPDX-License-Identifier: MIT

//! Incremental `/Info` and XMP metadata updates.

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use roxmltree::{Document as XmlDocument, Node, ParsingOptions};
use std::fmt::Write as _;

use crate::edit::{
    EditDocument, PdfDict, PdfValue, RevisionWriter, encode_pdf_text_string, write_dict,
};

/// A single metadata change. `value: None` deletes the property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfMetadataChange {
    /// One of the eight supported metadata URIs.
    pub key: String,
    /// Replacement UTF-8 value, or `None` to remove the property.
    pub value: Option<String>,
}

impl PdfMetadataChange {
    /// Set `key` to `value`.
    pub fn set(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: Some(value.into()),
        }
    }

    /// Remove `key`.
    pub fn remove(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: None,
        }
    }
}

const TITLE: &str = "http://purl.org/dc/terms/title";
const AUTHOR: &str = "http://purl.org/dc/terms/creator";
const DESCRIPTION: &str = "http://purl.org/dc/terms/description";
const KEYWORDS: &str = "http://ns.adobe.com/pdf/1.3/Keywords";
const TOOL: &str = "http://ns.adobe.com/xap/1.0/CreatorTool";
const PRODUCER: &str = "http://ns.adobe.com/pdf/1.3/Producer";
const CREATED: &str = "http://ns.adobe.com/xap/1.0/CreateDate";
const MODIFIED: &str = "http://ns.adobe.com/xap/1.0/ModifyDate";

const INFO_KEYS: [(&str, &[u8]); 8] = [
    (TITLE, b"Title"),
    (AUTHOR, b"Author"),
    (DESCRIPTION, b"Subject"),
    (KEYWORDS, b"Keywords"),
    (TOOL, b"Creator"),
    (PRODUCER, b"Producer"),
    (CREATED, b"CreationDate"),
    (MODIFIED, b"ModDate"),
];

const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const DC_ELEM_NS: &str = "http://purl.org/dc/elements/1.1/";
const DC_TERMS_NS: &str = "http://purl.org/dc/terms/";
const XMP_NS: &str = "http://ns.adobe.com/xap/1.0/";
const PDF_NS: &str = "http://ns.adobe.com/pdf/1.3/";
const ADOBE_META_NS: &str = "adobe:ns:meta/";

/// Apply metadata edits to the Info dictionary and existing XMP packet.
///
/// Missing properties stay unchanged, `value: None` deletes a property and
/// `Some("")` writes an empty value. Every successful call with at least one
/// change appends an incremental revision preserving the exact input prefix.
pub fn metadata_write(
    data: &[u8],
    changes: &[PdfMetadataChange],
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    check_cancelled(control)?;
    if changes.len() > 8 {
        return Err(Error::argument(
            "PDF metadata writer supports eight distinct properties",
        ));
    }
    let mut seen = 0u8;
    let mut converted: Vec<(usize, Option<String>, Option<String>)> = Vec::new();
    for change in changes {
        let Some(index) = INFO_KEYS
            .iter()
            .position(|(key, _)| *key == change.key.as_str())
        else {
            return Err(Error::argument(
                "Unsupported or duplicate PDF metadata property",
            ));
        };
        if seen & (1 << index) != 0 {
            return Err(Error::argument(
                "Unsupported or duplicate PDF metadata property",
            ));
        }
        seen |= 1 << index;
        let Some(value) = change.value.as_deref() else {
            converted.push((index, None, None));
            continue;
        };
        validate_pdf_text(value)?;
        validate_xml_text(value)?;
        if index >= 6 {
            let (pdf_date, xmp_date) = convert_date(value)?;
            converted.push((index, Some(pdf_date), Some(xmp_date)));
        } else {
            converted.push((index, Some(value.to_owned()), Some(value.to_owned())));
        }
    }

    let mut doc = EditDocument::open_unencrypted(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    crate::forms::validate_page_streams(&mut doc, control)?;
    if changes.is_empty() {
        poll_control(control, Stage::Export, data.len() as u64, data.len() as u64)?;
        return Ok(data.to_vec());
    }
    require_no_permission_constraints(&mut doc)?;
    let catalog = doc.catalog()?;
    let catalog_dict = catalog
        .as_dict()
        .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
        .clone();
    if let Some(acroform) = doc.dict_get(&catalog_dict, b"AcroForm")? {
        let form_dict = acroform
            .as_dict()
            .ok_or_else(|| Error::format("PDF AcroForm is not a dictionary"))?
            .clone();
        if doc.dict_get(&form_dict, b"XFA")?.is_some() {
            return Err(Error::format(
                "PDF XFA metadata synchronization is unsupported",
            ));
        }
    }
    let mut info = match doc.info()? {
        Some(value) => value
            .as_dict()
            .ok_or_else(|| Error::format("PDF Info is not a dictionary"))?
            .clone(),
        None => PdfDict::new(),
    };
    for (index, pdf_value, _) in &converted {
        let pdf_key = INFO_KEYS[*index].1;
        match pdf_value {
            Some(value) => {
                info.insert(
                    pdf_key.to_vec(),
                    PdfValue::string(encode_pdf_text_string(value)),
                );
            }
            None => info.remove(pdf_key),
        }
    }

    let xmp_raw = catalog_dict.get(b"Metadata").cloned();
    let mut updated_xmp = None;
    if let Some(raw) = xmp_raw {
        let resolved = doc.resolve(&raw)?;
        if !resolved.is_null() {
            let stream = resolved
                .as_stream()
                .ok_or_else(|| Error::format("PDF Metadata is not a stream"))?;
            if stream.data.len() > Limits::MAX_XMP_BYTES {
                return Err(Error::limit("XMP packet exceeds 1 MiB"));
            }
            let decoded = doc.stream_bytes(&resolved)?;
            if decoded.len() > Limits::MAX_XMP_BYTES {
                return Err(Error::limit("XMP packet exceeds 1 MiB"));
            }
            let xmp_changes: Vec<XmpChange> = converted
                .iter()
                .filter_map(|(index, _, xmp_value)| {
                    xmp_value.as_ref().map(|value| XmpChange {
                        key: INFO_KEYS[*index].0,
                        value: Some(value.clone()),
                    })
                })
                .chain(
                    converted
                        .iter()
                        .filter(|(_, _, xmp_value)| xmp_value.is_none())
                        .map(|(index, _, _)| XmpChange {
                            key: INFO_KEYS[*index].0,
                            value: None,
                        }),
                )
                .collect();
            updated_xmp = Some(rewrite_xmp_packet(&decoded, &xmp_changes, control)?);
        }
    }

    let mut writer = RevisionWriter::new(&doc);
    let info_id = writer.reserve_id()?;
    let mut info_body = Vec::new();
    write_dict(&mut info_body, &info, doc.input(), &[]);
    writer.append_object(info_id, 0, &info_body)?;
    let mut root_override = None;
    if let Some(packet) = updated_xmp {
        let xmp_id = writer.reserve_id()?;
        let mut body = Vec::new();
        body.extend_from_slice(b"<< /Type /Metadata /Subtype /XML /Length ");
        body.extend_from_slice(packet.len().to_string().as_bytes());
        body.extend_from_slice(b" >>\nstream\n");
        body.extend_from_slice(&packet);
        body.extend_from_slice(b"\nendstream");
        writer.append_object(xmp_id, 0, &body)?;
        let root_id = writer.reserve_id()?;
        let mut root_dict = catalog_dict.clone();
        root_dict.remove(b"Metadata");
        root_dict.insert(b"Metadata".to_vec(), PdfValue::reference(xmp_id, 0));
        let mut root_body = Vec::new();
        write_dict(&mut root_body, &root_dict, doc.input(), &[b"Metadata"]);
        root_body.truncate(root_body.len().saturating_sub(2));
        root_body.extend_from_slice(format!(" /Metadata {xmp_id} 0 R >>").as_bytes());
        writer.append_object(root_id, 0, &root_body)?;
        root_override = Some((root_id, 0));
    }
    writer.finish(&doc, root_override, Some((info_id, 0)), control)
}

fn require_no_permission_constraints(doc: &mut EditDocument<'_>) -> Result<()> {
    let catalog = doc.catalog()?;
    let Some(dict) = catalog.as_dict() else {
        return Err(Error::format("PDF catalog is not a dictionary"));
    };
    let dict = dict.clone();
    if let Some(raw) = dict.get(b"Perms").cloned() {
        let perms = doc.resolve(&raw)?;
        if !perms.is_null() {
            return Err(Error::format(
                "PDF catalog permission constraints are unsupported for writing",
            ));
        }
    }
    Ok(())
}

fn validate_pdf_text(text: &str) -> Result<()> {
    if text.len() > 65_536 {
        return Err(Error::limit("PDF annotation text exceeds 64 KiB"));
    }
    let mut encoded = 2usize;
    for ch in text.chars() {
        encoded += if u32::from(ch) > 0xffff { 4 } else { 2 };
    }
    if encoded > 65_536 {
        return Err(Error::limit("PDF annotation UTF-16 string exceeds 64 KiB"));
    }
    Ok(())
}

fn validate_xml_text(text: &str) -> Result<()> {
    if text.chars().any(|ch| {
        let code = u32::from(ch);
        code == 0xfffe
            || code == 0xffff
            || (code < 0x20 && !matches!(code, 0x09 | 0x0a | 0x0d))
            || (0xd800..=0xdfff).contains(&code)
    }) {
        return Err(Error::encoding("Invalid XML character in metadata value"));
    }
    Ok(())
}

fn convert_date(text: &str) -> Result<(String, String)> {
    let bytes = text.as_bytes();
    let mut at = 0usize;
    let native = bytes.len() >= 2 && bytes[0] == b'D' && bytes[1] == b':';
    if native {
        at = 2;
    }
    let mut part = [0u32; 6];
    let mut precision = 1usize;
    let read_digits = |at: &mut usize, count: usize, out: &mut u32| -> bool {
        if *at + count > bytes.len() {
            return false;
        }
        let mut value = 0u32;
        for _ in 0..count {
            let byte = bytes[*at];
            if !byte.is_ascii_digit() {
                return false;
            }
            value = value * 10 + u32::from(byte - b'0');
            *at += 1;
        }
        *out = value;
        true
    };
    let unsupported = || {
        Error::argument("PDF/XMP date precision cannot be represented without losing information")
    };
    let invalid = || Error::argument("Invalid PDF D: or ISO8601 metadata date");
    if !read_digits(&mut at, 4, &mut part[0]) {
        return Err(invalid());
    }
    if native {
        while at < bytes.len() && bytes[at].is_ascii_digit() && precision < 6 {
            if !read_digits(&mut at, 2, &mut part[precision]) {
                return Err(invalid());
            }
            precision += 1;
        }
        if precision == 4 {
            return Err(unsupported());
        }
    } else {
        while precision < 3 && at < bytes.len() && bytes[at] == b'-' {
            at += 1;
            if !read_digits(&mut at, 2, &mut part[precision]) {
                return Err(invalid());
            }
            precision += 1;
        }
        if at < bytes.len() && bytes[at] == b'T' {
            if precision != 3 {
                return Err(invalid());
            }
            at += 1;
            if !read_digits(&mut at, 2, &mut part[3]) || at >= bytes.len() || bytes[at] != b':' {
                return Err(invalid());
            }
            at += 1;
            if !read_digits(&mut at, 2, &mut part[4]) {
                return Err(invalid());
            }
            precision = 5;
            if at < bytes.len() && bytes[at] == b':' {
                at += 1;
                if !read_digits(&mut at, 2, &mut part[5]) {
                    return Err(invalid());
                }
                precision = 6;
            }
            if at < bytes.len() && bytes[at] == b'.' {
                at += 1;
                let start = at;
                let mut nonzero = false;
                if precision != 6 {
                    return Err(invalid());
                }
                while at < bytes.len() && bytes[at].is_ascii_digit() {
                    if bytes[at] != b'0' {
                        nonzero = true;
                    }
                    at += 1;
                }
                if at == start {
                    return Err(invalid());
                }
                if nonzero {
                    return Err(unsupported());
                }
            }
        }
    }
    let mut zone = 0u32;
    let mut zone_hours = 0u32;
    let mut zone_minutes = 0u32;
    if at < bytes.len() {
        if precision < 5 {
            return Err(unsupported());
        }
        if bytes[at] == b'Z' {
            zone = 1;
            at += 1;
        } else if bytes[at] == b'+' || bytes[at] == b'-' {
            zone = if bytes[at] == b'+' { 2 } else { 3 };
            at += 1;
            if !read_digits(&mut at, 2, &mut zone_hours) {
                return Err(invalid());
            }
            if at < bytes.len() {
                let quote = native && bytes[at] == b'\'';
                if bytes[at] == b':' || quote {
                    at += 1;
                }
                if !read_digits(&mut at, 2, &mut zone_minutes) {
                    return Err(invalid());
                }
                if quote && at < bytes.len() && bytes[at] == b'\'' {
                    at += 1;
                }
            }
        } else {
            return Err(invalid());
        }
    }
    if at != bytes.len()
        || part[0] == 0
        || part[0] > 9999
        || (precision >= 2 && (part[1] == 0 || part[1] > 12))
        || part[3] > 23
        || part[4] > 59
        || part[5] > 59
        || zone_hours > 23
        || zone_minutes > 59
    {
        return Err(invalid());
    }
    if precision >= 3 {
        let days = [31u32, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let year = part[0];
        let mut maximum = days[(part[1] - 1) as usize];
        if part[1] == 2 && year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) {
            maximum += 1;
        }
        if part[2] == 0 || part[2] > maximum {
            return Err(invalid());
        }
    }
    let mut pdf = format!("D:{:04}", part[0]);
    let mut xmp = format!("{:04}", part[0]);
    for (offset, &value) in part[1..precision].iter().enumerate() {
        let index = offset + 1;
        let _ = write!(&mut pdf, "{value:02}");
        let separator = match index {
            1 | 2 => '-',
            3 => 'T',
            _ => ':',
        };
        xmp.push(separator);
        let _ = write!(&mut xmp, "{value:02}");
    }
    if zone == 1 {
        pdf.push('Z');
        xmp.push('Z');
    } else if zone != 0 {
        let sign = if zone == 2 { '+' } else { '-' };
        let _ = write!(&mut pdf, "{sign}{zone_hours:02}'{zone_minutes:02}'");
        let _ = write!(&mut xmp, "{sign}{zone_hours:02}:{zone_minutes:02}");
    }
    Ok((pdf, xmp))
}

#[derive(Debug, Clone)]
struct XmpChange {
    key: &'static str,
    value: Option<String>,
}

fn rewrite_xmp_packet(
    packet: &[u8],
    changes: &[XmpChange],
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    if packet.is_empty() || packet.len() > Limits::MAX_XMP_BYTES {
        return Err(Error::limit("XMP packet exceeds 1 MiB"));
    }
    check_cancelled(control)?;
    let xml_owned = decode_xml_utf8(packet)?;
    let xml = strip_xml_declaration(xml_owned.trim_start_matches('\u{feff}'));
    if xml.contains("<!DOCTYPE") || xml.contains("<!ENTITY") {
        return Err(Error::format("XMP document types are not allowed"));
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 65_536,
        entity_resolver: None,
    };
    let document = XmlDocument::parse_with_options(xml, options)
        .map_err(|_| Error::format("Invalid XMP XML"))?;
    let root = document.root_element();
    let rdf = locate_rdf(root)?;
    if rdf
        .children()
        .filter(|node| node.is_element() && is_rdf(*node, "RDF"))
        .count()
        > 1
    {
        return Err(Error::format(
            "Multiple XMP RDF roots are unsupported for writing",
        ));
    }

    let mut edits: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    for description in rdf.children().filter(|node| {
        node.is_element()
            && node.tag_name().namespace() == Some(RDF_NS)
            && node.tag_name().name() == "Description"
    }) {
        let about_named = description
            .attribute((RDF_NS, "about"))
            .is_some_and(|about| !about.is_empty());
        if about_named
            || description.attribute((RDF_NS, "ID")).is_some()
            || description.attribute((RDF_NS, "nodeID")).is_some()
        {
            return Err(Error::format(
                "Named RDF subjects are unsupported for PDF metadata writing",
            ));
        }
        let opening_end = find_tag_end(xml, description.range().start)
            .ok_or_else(|| Error::format("Invalid XMP start tag"))?;
        let mut attr_removals = Vec::new();
        for attr in description.attributes() {
            let Some(ns) = attr.namespace() else {
                continue;
            };
            if ns == RDF_NS || ns == XML_NS {
                continue;
            }
            if let Some(key) = normalized_key(ns, attr.name())
                && let Some(change) = changes.iter().find(|change| change.key == key)
            {
                let _ = change;
                let range = attr.range();
                let mut start = range.start;
                while start > description.range().start
                    && xml.as_bytes()[start - 1].is_ascii_whitespace()
                {
                    start -= 1;
                }
                attr_removals.push((start, range.end));
            }
        }
        attr_removals.sort_unstable();
        for (start, end) in attr_removals {
            if start >= description.range().start && end <= opening_end {
                edits.push((start, end, Vec::new()));
            }
        }
        for child in description.children().filter(Node::is_element) {
            let Some(ns) = child.tag_name().namespace() else {
                continue;
            };
            if let Some(key) = normalized_key(ns, child.tag_name().name())
                && changes.iter().any(|change| change.key == key)
            {
                let range = child.range();
                edits.push((range.start, range.end, Vec::new()));
            }
        }
    }

    let mut replacement = Vec::new();
    let present: Vec<&XmpChange> = changes.iter().filter(|c| c.value.is_some()).collect();
    if !present.is_empty() {
        replacement.extend_from_slice(
            format!(
                "<rdf:Description xmlns:rdf=\"{RDF_NS}\" xmlns:dc=\"{DC_ELEM_NS}\" xmlns:xmp=\"{XMP_NS}\" xmlns:pdf=\"{PDF_NS}\" rdf:about=\"\">"
            )
            .as_bytes(),
        );
        for change in present {
            let Some(value) = change.value.as_deref() else {
                continue;
            };
            let (prefix, tag, kind) = if let Some(tag) = change.key.strip_prefix(DC_TERMS_NS) {
                ("dc", tag, if tag == "creator" { 1 } else { 2 })
            } else if let Some(tag) = change.key.strip_prefix(XMP_NS) {
                ("xmp", tag, 0)
            } else {
                ("pdf", change.key.strip_prefix(PDF_NS).unwrap_or(""), 0)
            };
            replacement.extend_from_slice(format!("<{prefix}:{tag}>").as_bytes());
            if kind == 1 {
                replacement.extend_from_slice(b"<rdf:Seq><rdf:li>");
            } else if kind == 2 {
                replacement.extend_from_slice(b"<rdf:Alt><rdf:li xml:lang=\"x-default\">");
            }
            push_xml_escaped(&mut replacement, value, false);
            if kind == 1 {
                replacement.extend_from_slice(b"</rdf:li></rdf:Seq>");
            } else if kind == 2 {
                replacement.extend_from_slice(b"</rdf:li></rdf:Alt>");
            }
            replacement.extend_from_slice(format!("</{prefix}:{tag}>").as_bytes());
        }
        replacement.extend_from_slice(b"</rdf:Description>");
    }
    let rdf_range = rdf.range();
    let close_start = find_close_tag_start(xml, rdf_range.start, rdf_range.end)
        .ok_or_else(|| Error::format("Invalid XMP RDF closing tag"))?;
    if !replacement.is_empty() {
        edits.push((close_start, close_start, replacement));
    }
    edits.sort_by_key(|(start, end, _)| (*start, *end));
    let mut out = String::new();
    let mut cursor = 0usize;
    for (start, end, replacement) in edits {
        if start < cursor || start > xml.len() || end > xml.len() || end < start {
            return Err(Error::format("Invalid XMP edit range"));
        }
        out.push_str(&xml[cursor..start]);
        out.push_str(&String::from_utf8_lossy(&replacement));
        cursor = end;
    }
    out.push_str(&xml[cursor..]);
    let expanded = expand_self_closing(&out);
    if expanded.len() > Limits::MAX_XMP_BYTES {
        return Err(Error::limit("Written XMP packet exceeds 1 MiB"));
    }
    let mut result = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>".to_vec();
    result.extend_from_slice(&expanded);
    Ok(result)
}

fn strip_xml_declaration(xml: &str) -> &str {
    let trimmed = xml.trim_start();
    let leading = xml.len() - trimmed.len();
    if trimmed.starts_with("<?xml")
        && let Some(end) = trimmed.find("?>")
    {
        return &xml[leading + end + 2..];
    }
    xml
}

fn locate_rdf<'a, 'input>(root: Node<'a, 'input>) -> Result<Node<'a, 'input>> {
    if root.tag_name().namespace() == Some(RDF_NS) && root.tag_name().name() == "RDF" {
        return Ok(root);
    }
    if root.tag_name().namespace() == Some(ADOBE_META_NS) && root.tag_name().name() == "xmpmeta" {
        return root
            .children()
            .find(|node| node.is_element() && is_rdf(*node, "RDF"))
            .ok_or_else(|| Error::format("XMP packet missing rdf:RDF"));
    }
    Err(Error::format("Invalid XMP packet root"))
}

fn is_rdf(node: Node<'_, '_>, local: &str) -> bool {
    node.tag_name().namespace() == Some(RDF_NS) && node.tag_name().name() == local
}

fn normalized_key(ns: &str, local: &str) -> Option<&'static str> {
    let key = if ns == DC_ELEM_NS {
        format!("{DC_TERMS_NS}{local}")
    } else {
        format!("{ns}{local}")
    };
    INFO_KEYS
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(candidate, _)| *candidate)
}

fn decode_xml_utf8(data: &[u8]) -> Result<String> {
    if data.starts_with(&[0xfe, 0xff]) {
        let mut units = Vec::with_capacity((data.len() - 2) / 2);
        let body = &data[2..];
        if !body.len().is_multiple_of(2) {
            return Err(Error::format("Malformed UTF-16BE XMP"));
        }
        for pair in body.as_chunks::<2>().0 {
            units.push(u16::from_be_bytes(*pair));
        }
        return String::from_utf16(&units).map_err(|_| Error::format("Malformed UTF-16BE XMP"));
    }
    if data.starts_with(&[0xff, 0xfe]) {
        let mut units = Vec::with_capacity((data.len() - 2) / 2);
        let body = &data[2..];
        if !body.len().is_multiple_of(2) {
            return Err(Error::format("Malformed UTF-16LE XMP"));
        }
        for pair in body.as_chunks::<2>().0 {
            units.push(u16::from_le_bytes(*pair));
        }
        return String::from_utf16(&units).map_err(|_| Error::format("Malformed UTF-16LE XMP"));
    }
    let text =
        std::str::from_utf8(data).map_err(|_| Error::format("XMP packet is not valid UTF-8"))?;
    Ok(text.to_owned())
}

fn find_tag_end(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut quote = None;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(q) = quote {
            if byte == q {
                quote = None;
            }
        } else if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
        } else if byte == b'>' {
            return Some(index + 1);
        }
        index += 1;
    }
    None
}

fn find_close_tag_start(xml: &str, start: usize, end: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut index = end;
    while index >= start + 2 {
        if bytes[index - 2] == b'<' && bytes[index - 1] == b'/' {
            return Some(index - 2);
        }
        index -= 1;
    }
    None
}

fn push_xml_escaped(out: &mut Vec<u8>, text: &str, attribute: bool) {
    for ch in text.chars() {
        match ch {
            '&' => out.extend_from_slice(b"&amp;"),
            '<' => out.extend_from_slice(b"&lt;"),
            '>' => out.extend_from_slice(b"&gt;"),
            '"' => out.extend_from_slice(b"&quot;"),
            '\r' => out.extend_from_slice(b"&#xD;"),
            '\n' if attribute => out.extend_from_slice(b"&#xA;"),
            '\t' if attribute => out.extend_from_slice(b"&#x9;"),
            _ => {
                let mut buffer = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
}

/// Expand empty-element start tags (`<x/>` -> `<x></x>`) like Expat output,
/// preserving comments, PIs, CDATA sections and attribute text verbatim.
fn expand_self_closing(xml: &str) -> Vec<u8> {
    let bytes = xml.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 64);
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'<' {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        if bytes[index..].starts_with(b"<!--")
            && let Some(rel) = find_bytes(&bytes[index + 4..], b"-->")
        {
            let end = index + 4 + rel + 3;
            out.extend_from_slice(&bytes[index..end]);
            index = end;
            continue;
        }
        if bytes[index..].starts_with(b"<?")
            && let Some(rel) = find_bytes(&bytes[index + 2..], b"?>")
        {
            let end = index + 2 + rel + 2;
            out.extend_from_slice(&bytes[index..end]);
            index = end;
            continue;
        }
        if bytes[index..].starts_with(b"<![CDATA[")
            && let Some(rel) = find_bytes(&bytes[index + 9..], b"]]>")
        {
            let end = index + 9 + rel + 3;
            out.extend_from_slice(&bytes[index..end]);
            index = end;
            continue;
        }
        if (bytes[index..].starts_with(b"</") || bytes[index..].starts_with(b"<!"))
            && let Some(end) = find_tag_end(xml, index)
        {
            out.extend_from_slice(&bytes[index..end]);
            index = end;
            continue;
        }
        let Some(end) = find_tag_end(xml, index) else {
            out.push(bytes[index]);
            index += 1;
            continue;
        };
        let tag = &bytes[index..end];
        if tag.len() >= 2 && tag[tag.len() - 2] == b'/' {
            let mut name_end = 1;
            while name_end < tag.len() - 2
                && !tag[name_end].is_ascii_whitespace()
                && tag[name_end] != b'/'
            {
                name_end += 1;
            }
            let name = &tag[1..name_end];
            if !name.is_empty() {
                out.extend_from_slice(&tag[..tag.len() - 2]);
                out.push(b'>');
                out.extend_from_slice(b"</");
                out.extend_from_slice(name);
                out.push(b'>');
                index = end;
                continue;
            }
        }
        out.extend_from_slice(tag);
        index = end;
    }
    out
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
