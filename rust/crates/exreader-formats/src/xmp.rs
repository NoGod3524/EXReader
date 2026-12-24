// SPDX-License-Identifier: MIT

//! XMP RDF/XML packet metadata parser mirroring `exr_metadata_read_xmp` (`src/xmp.c`).

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::text::MetadataEntry;
use roxmltree::{Document as XmlDoc, Node, ParsingOptions};

const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMPMETA_NS: &str = "adobe:ns:meta/";
const DC_ELEM_NS: &str = "http://purl.org/dc/elements/1.1/";
const DC_TERMS_NS: &str = "http://purl.org/dc/terms/";

/// Parse document-subject XMP simple literals, `rdf:Seq`/`rdf:Bag` values,
/// and preferred `rdf:Alt` (`xml:lang="x-default"` or first item).
///
/// Mirrors `exr_metadata_read_xmp` in `src/xmp.c`: rejects DTDs/entities,
/// nesting deeper than 64, named `rdf:about` subjects, mixed container content,
/// duplicate `x-default` entries, literals above 64 KiB, more than 4,096 values,
/// and packets above 1 MiB.
pub fn read_xmp(data: &[u8], control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
    if data.is_empty() {
        return Err(Error::argument("Missing XMP packet"));
    }
    if data.len() > Limits::MAX_XMP_BYTES {
        return Err(Error::limit("XMP packet exceeds 1 MiB"));
    }
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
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
    check_depth(root, 1)?;
    let rdf_node = if root.tag_name().namespace() == Some(RDF_NS) && root.tag_name().name() == "RDF"
    {
        root
    } else if root.tag_name().namespace() == Some(XMPMETA_NS) && root.tag_name().name() == "xmpmeta"
    {
        root.children()
            .find(|n| {
                n.is_element()
                    && n.tag_name().namespace() == Some(RDF_NS)
                    && n.tag_name().name() == "RDF"
            })
            .ok_or_else(|| Error::format("XMP contains no RDF metadata"))?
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
                Some(c) if c.tag_name().namespace() == Some(RDF_NS) => {
                    let kind = c.tag_name().name();
                    if matches!(kind, "Seq" | "Bag" | "Alt") {
                        // Reject non-whitespace direct text mixed with the container.
                        for sib in prop.children().filter(Node::is_text) {
                            if let Some(t) = sib.text()
                                && t.bytes()
                                    .any(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                            {
                                return Err(Error::format("Mixed XMP container content"));
                            }
                        }
                        for sib in c.children().filter(Node::is_text) {
                            if let Some(t) = sib.text()
                                && t.bytes()
                                    .any(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                            {
                                return Err(Error::format("Mixed XMP container content"));
                            }
                        }
                    }
                    match kind {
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
                                let is_default =
                                    li.attribute((XML_NS, "lang")) == Some("x-default");
                                if is_default && saw_x_default {
                                    return Err(Error::format(
                                        "Duplicate XMP x-default alternative",
                                    ));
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
                    }
                }
                Some(_) => {}
            }
        }
    }

    poll_control(control, Stage::Read, data.len() as u64, data.len() as u64)?;
    Ok(entries)
}

fn check_depth(node: Node<'_, '_>, depth: usize) -> Result<()> {
    if depth > 64 {
        return Err(Error::limit("XMP nesting exceeds 64"));
    }
    for ch in node.children().filter(Node::is_element) {
        check_depth(ch, depth + 1)?;
    }
    Ok(())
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
            if t.len() > Limits::MAX_METADATA_VALUE_BYTES.saturating_sub(out.len()) {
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
