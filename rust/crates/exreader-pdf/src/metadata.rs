// SPDX-License-Identifier: MIT

//! PDF Info dictionary and XMP metadata extraction matching `src/pdf_document.c` and `src/xmp.c`.

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::text::MetadataEntry;
use hayro_syntax::Pdf;
use hayro_syntax::object::{DateTime, Dict, Stream};
use roxmltree::{Document as XmlDoc, Node, ParsingOptions};

use crate::encoding::decode_pdf_text_string;

const INFO_KEYS: [(&[u8], &str); 8] = [
    (b"Title", "http://purl.org/dc/terms/title"),
    (b"Author", "http://purl.org/dc/terms/creator"),
    (b"Subject", "http://purl.org/dc/terms/description"),
    (b"Keywords", "http://ns.adobe.com/pdf/1.3/Keywords"),
    (b"Creator", "http://ns.adobe.com/xap/1.0/CreatorTool"),
    (b"Producer", "http://ns.adobe.com/pdf/1.3/Producer"),
    (b"CreationDate", "http://ns.adobe.com/xap/1.0/CreateDate"),
    (b"ModDate", "http://ns.adobe.com/xap/1.0/ModifyDate"),
];

const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const DC_ELEM_NS: &str = "http://purl.org/dc/elements/1.1/";
const DC_TERMS_NS: &str = "http://purl.org/dc/terms/";

/// Read document metadata from raw `/Info` entries (or `hayro-syntax` fallback),
/// then merge catalog `/Metadata` XMP packet entries (XMP replaces matching keys).
pub fn read_metadata(
    pdf: &Pdf,
    raw_info: &[(Vec<u8>, Vec<u8>)],
    control: Option<&Control<'_>>,
) -> Result<Vec<MetadataEntry>> {
    let xref = pdf.xref();
    let mut entries = Vec::new();
    if raw_info.is_empty() {
        let meta = pdf.metadata();
        let pairs: [(&Option<Box<[u8]>>, &str); 6] = [
            (&meta.title, "http://purl.org/dc/terms/title"),
            (&meta.author, "http://purl.org/dc/terms/creator"),
            (&meta.subject, "http://purl.org/dc/terms/description"),
            (&meta.keywords, "http://ns.adobe.com/pdf/1.3/Keywords"),
            (&meta.creator, "http://ns.adobe.com/xap/1.0/CreatorTool"),
            (&meta.producer, "http://ns.adobe.com/pdf/1.3/Producer"),
        ];
        for (raw, key) in pairs {
            if let Some(bytes) = raw
                && let Ok(value) = decode_pdf_text_string(bytes)
            {
                entries.push(MetadataEntry::new(key, value));
            }
        }
        if let Some(dt) = &meta.creation_date {
            entries.push(MetadataEntry::new(
                "http://ns.adobe.com/xap/1.0/CreateDate",
                format_pdf_date(dt),
            ));
        }
        if let Some(dt) = &meta.modification_date {
            entries.push(MetadataEntry::new(
                "http://ns.adobe.com/xap/1.0/ModifyDate",
                format_pdf_date(dt),
            ));
        }
    } else {
        for (i, &(pdf_key, uri_key)) in INFO_KEYS.iter().enumerate() {
            poll_control(control, Stage::Read, i as u64, INFO_KEYS.len() as u64)?;
            if let Some((_, raw)) = raw_info.iter().find(|(k, _)| k.as_slice() == pdf_key) {
                let value = decode_pdf_text_string(raw)?;
                entries.push(MetadataEntry::new(uri_key, value));
            }
        }
    }

    if let Some(catalog) = xref.get::<Dict<'_>>(xref.root_id())
        && let Some(xmp_stream) = catalog.get::<Stream<'_>>(b"Metadata")
        && let Ok(decoded) = xmp_stream.decoded_data()
    {
        let xmp_entries = parse_xmp(&decoded, control)?;
        if !xmp_entries.is_empty() {
            entries.retain(|info| !xmp_entries.iter().any(|x| x.key == info.key));
            if xmp_entries.len() > Limits::MAX_METADATA_ENTRIES.saturating_sub(entries.len()) {
                return Err(Error::limit("PDF metadata exceeds 4096 values"));
            }
            entries.extend(xmp_entries);
            let total_bytes: usize = entries
                .iter()
                .map(|e| e.key.len() + e.value.len() + 2)
                .sum();
            if total_bytes > Limits::MAX_METADATA_BYTES {
                return Err(Error::limit("PDF metadata exceeds 8 MiB"));
            }
        }
    }

    Ok(entries)
}

fn format_pdf_date(dt: &DateTime) -> String {
    let sign = if dt.utc_offset_hour < 0 { '-' } else { '+' };
    let oh = dt.utc_offset_hour.unsigned_abs();
    if oh == 0 && dt.utc_offset_minute == 0 {
        format!(
            "D:{:04}{:02}{:02}{:02}{:02}{:02}Z",
            dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
        )
    } else {
        format!(
            "D:{:04}{:02}{:02}{:02}{:02}{:02}{sign}{oh:02}'{:02}'",
            dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second, dt.utc_offset_minute
        )
    }
}

/// Parse an XMP RDF/XML metadata packet matching `exr_metadata_read_xmp` in `src/xmp.c`.
pub fn parse_xmp(data: &[u8], control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    if data.len() > Limits::MAX_XMP_BYTES {
        return Err(Error::limit("XMP packet exceeds 1 MiB"));
    }
    check_cancelled(control)?;
    let xml_str =
        std::str::from_utf8(data).map_err(|_| Error::encoding("XMP packet is not valid UTF-8"))?;
    let trimmed = xml_str.trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
    if trimmed.contains("<!DOCTYPE") || trimmed.contains("<!ENTITY") {
        return Err(Error::format("XMP document types are not allowed"));
    }

    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 65_536,
        entity_resolver: None,
    };
    let doc = XmlDoc::parse_with_options(trimmed, options)
        .map_err(|err| Error::format(format!("Invalid XMP XML: {err}")))?;

    let root = doc.root_element();
    let rdf_node = if root.tag_name().namespace() == Some(RDF_NS) && root.tag_name().name() == "RDF"
    {
        root
    } else if root.tag_name().namespace() == Some("adobe:ns:meta/")
        && root.tag_name().name() == "xmpmeta"
    {
        root.children()
            .find(|n| {
                n.is_element()
                    && n.tag_name().namespace() == Some(RDF_NS)
                    && n.tag_name().name() == "RDF"
            })
            .ok_or_else(|| Error::format("XMP packet missing rdf:RDF"))?
    } else {
        return Err(Error::format("Invalid XMP packet root"));
    };

    let mut entries = Vec::new();
    let mut bytes_used = 0usize;

    for desc in rdf_node.children().filter(|n| {
        n.is_element()
            && n.tag_name().namespace() == Some(RDF_NS)
            && n.tag_name().name() == "Description"
    }) {
        check_cancelled(control)?;
        if let Some(about) = desc.attribute((RDF_NS, "about"))
            && !about.is_empty()
        {
            return Err(Error::format(
                "Named RDF subjects are not supported in XMP metadata",
            ));
        }

        for attr in desc.attributes() {
            if attr.namespace() == Some(RDF_NS)
                || (attr.namespace() == Some(XML_NS) && attr.name() == "lang")
            {
                continue;
            }
            let Some(ns) = attr.namespace() else {
                return Err(Error::format("XMP properties must have a namespace"));
            };
            let key = normalize_xmp_key(ns, attr.name())?;
            let val = attr.value();
            if val.len() > Limits::MAX_METADATA_VALUE_BYTES {
                return Err(Error::limit("XMP literal exceeds 64 KiB"));
            }
            push_entry(&mut entries, &mut bytes_used, key, val.to_owned())?;
        }

        for prop in desc.children().filter(Node::is_element) {
            check_cancelled(control)?;
            if prop.attribute((RDF_NS, "resource")).is_some()
                || prop.attribute((RDF_NS, "parseType")).is_some()
            {
                continue;
            }
            let Some(ns) = prop.tag_name().namespace() else {
                return Err(Error::format("XMP properties must have a namespace"));
            };
            let key = normalize_xmp_key(ns, prop.tag_name().name())?;
            let container = prop.children().find(Node::is_element);
            match container {
                None => {
                    let val = collect_text(prop)?;
                    push_entry(&mut entries, &mut bytes_used, key, val)?;
                }
                Some(c) if c.tag_name().namespace() == Some(RDF_NS) => match c.tag_name().name() {
                    "Seq" | "Bag" => {
                        for li in c.children().filter(|n| {
                            n.is_element()
                                && n.tag_name().namespace() == Some(RDF_NS)
                                && n.tag_name().name() == "li"
                        }) {
                            if li.attribute((RDF_NS, "resource")).is_some()
                                || li.attribute((RDF_NS, "parseType")).is_some()
                            {
                                continue;
                            }
                            let val = collect_text(li)?;
                            push_entry(&mut entries, &mut bytes_used, key.clone(), val)?;
                        }
                    }
                    "Alt" => {
                        let mut chosen: Option<String> = None;
                        let mut saw_x_default = false;
                        for li in c.children().filter(|n| {
                            n.is_element()
                                && n.tag_name().namespace() == Some(RDF_NS)
                                && n.tag_name().name() == "li"
                        }) {
                            if li.attribute((RDF_NS, "resource")).is_some()
                                || li.attribute((RDF_NS, "parseType")).is_some()
                            {
                                continue;
                            }
                            let is_default = li.attribute((XML_NS, "lang")) == Some("x-default");
                            if is_default && saw_x_default {
                                return Err(Error::format("Duplicate XMP x-default alternative"));
                            }
                            let val = collect_text(li)?;
                            if is_default {
                                chosen = Some(val);
                                saw_x_default = true;
                            } else if !saw_x_default && chosen.is_none() {
                                chosen = Some(val);
                            }
                        }
                        if let Some(val) = chosen {
                            push_entry(&mut entries, &mut bytes_used, key, val)?;
                        }
                    }
                    _ => {}
                },
                Some(_) => {}
            }
        }
    }

    Ok(entries)
}

fn normalize_xmp_key(ns: &str, local: &str) -> Result<String> {
    if ns.is_empty() || local.is_empty() {
        return Err(Error::format("XMP properties must have a namespace"));
    }
    let key = if ns == DC_ELEM_NS {
        format!("{DC_TERMS_NS}{local}")
    } else {
        format!("{ns}{local}")
    };
    if key.len() > 4096 {
        return Err(Error::limit("XMP property key exceeds 4096 bytes"));
    }
    Ok(key)
}

fn collect_text(node: Node<'_, '_>) -> Result<String> {
    let mut out = String::new();
    for child in node.descendants().filter(Node::is_text) {
        if let Some(t) = child.text() {
            if out.len() + t.len() > Limits::MAX_METADATA_VALUE_BYTES {
                return Err(Error::limit("XMP literal exceeds 64 KiB"));
            }
            out.push_str(t);
        }
    }
    Ok(out)
}

fn push_entry(
    entries: &mut Vec<MetadataEntry>,
    bytes_used: &mut usize,
    key: String,
    value: String,
) -> Result<()> {
    let cost = key.len() + value.len() + 2;
    if cost > Limits::MAX_METADATA_BYTES.saturating_sub(*bytes_used) {
        return Err(Error::limit("XMP metadata exceeds 8 MiB"));
    }
    if entries.len() >= Limits::MAX_METADATA_ENTRIES {
        return Err(Error::limit("XMP exceeds 4096 literal values"));
    }
    *bytes_used += cost;
    entries.push(MetadataEntry::new(key, value));
    Ok(())
}
