// SPDX-License-Identifier: MIT

//! XMP RDF/XML packet metadata parser mirroring `exr_metadata_read_xmp` (`src/xmp.c`).

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::text::MetadataEntry;
use roxmltree::{Document as XmlDoc, Node, ParsingOptions};

use crate::xml::decode_xml_bytes;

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
/// and packets above 1 MiB. A property with any structured or resource-valued
/// content is omitted as a whole; its literal siblings are not reported alone.
pub fn read_xmp(data: &[u8], control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
    if data.is_empty() {
        return Err(Error::argument("Missing XMP packet"));
    }
    if data.len() > Limits::MAX_XMP_BYTES {
        return Err(Error::limit("XMP packet exceeds 1 MiB"));
    }
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let text = decode_xml_bytes(data)?;
    let options = ParsingOptions {
        allow_dtd: false,
        // Every node needs at least one packet byte, so this never truncates.
        nodes_limit: Limits::MAX_XMP_BYTES as u32,
        entity_resolver: None,
    };
    let doc = XmlDoc::parse_with_options(&text, options)
        .map_err(|err| Error::format(format!("Invalid XMP XML: {err}")))?;

    let root = doc.root_element();
    check_depth(root, 1)?;
    let mut reader = Reader::default();
    let mut saw_rdf = false;
    if is_rdf(root, "RDF") {
        saw_rdf = true;
        reader.descriptions(root, control)?;
    } else if root.tag_name().namespace() == Some(XMPMETA_NS) && root.tag_name().name() == "xmpmeta"
    {
        for rdf in root.children().filter(|&n| is_rdf(n, "RDF")) {
            saw_rdf = true;
            reader.descriptions(rdf, control)?;
        }
    } else {
        return Err(Error::format("Invalid XMP packet root"));
    }
    if !saw_rdf {
        return Err(Error::format("XMP contains no RDF metadata"));
    }

    poll_control(control, Stage::Read, data.len() as u64, data.len() as u64)?;
    Ok(reader.entries)
}

fn is_rdf(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element()
        && node.tag_name().namespace() == Some(RDF_NS)
        && node.tag_name().name() == name
}

/// `rdf:resource` and `rdf:parseType` mark values that are not literals.
fn is_structured(node: Node<'_, '_>) -> bool {
    node.has_attribute((RDF_NS, "resource")) || node.has_attribute((RDF_NS, "parseType"))
}

fn is_xml_space(text: &str) -> bool {
    text.bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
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

fn property_key(ns: Option<&str>, local: &str) -> Result<String> {
    let ns = ns
        .filter(|ns| !ns.is_empty())
        .ok_or_else(|| Error::format("XMP properties must have a namespace"))?;
    // The limit covers the expanded name, including its separator.
    if ns.len() + 1 + local.len() > 4096 {
        return Err(Error::limit("XMP property key exceeds 4096 bytes"));
    }
    Ok(if ns == DC_ELEM_NS {
        format!("{DC_TERMS_NS}{local}")
    } else {
        format!("{ns}{local}")
    })
}

fn push_literal(out: &mut String, text: &str) -> Result<()> {
    if text.len() > Limits::MAX_METADATA_VALUE_BYTES.saturating_sub(out.len()) {
        return Err(Error::limit("XMP literal exceeds 64 KiB"));
    }
    out.push_str(text);
    Ok(())
}

/// Text of an `rdf:li`, or `None` when it holds nested elements.
fn item_literal(item: Node<'_, '_>) -> Result<Option<String>> {
    let mut out = String::new();
    for child in item.children() {
        if child.is_element() {
            return Ok(None);
        }
        if child.is_text() {
            push_literal(&mut out, child.text().unwrap_or(""))?;
        }
    }
    Ok(Some(out))
}

#[derive(Default)]
struct Reader {
    entries: Vec<MetadataEntry>,
    bytes: usize,
}

impl Reader {
    fn descriptions(&mut self, rdf: Node<'_, '_>, control: Option<&Control<'_>>) -> Result<()> {
        for desc in rdf.children().filter(|&n| is_rdf(n, "Description")) {
            check_cancelled(control)?;
            if desc
                .attribute((RDF_NS, "about"))
                .is_some_and(|about| !about.is_empty())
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
                let key = property_key(attr.namespace(), attr.name())?;
                let mut value = String::new();
                push_literal(&mut value, attr.value())?;
                self.push(&key, value)?;
            }
            for prop in desc.children().filter(Node::is_element) {
                check_cancelled(control)?;
                let start = (self.entries.len(), self.bytes);
                if !self.property(prop)? {
                    self.entries.truncate(start.0);
                    self.bytes = start.1;
                }
            }
        }
        Ok(())
    }

    /// Read one property. `false` withdraws every value it has produced.
    fn property(&mut self, prop: Node<'_, '_>) -> Result<bool> {
        let key = property_key(prop.tag_name().namespace(), prop.tag_name().name())?;
        if is_structured(prop) {
            return Ok(false);
        }
        let mut literal = String::new();
        let mut in_container = false;
        for child in prop.children() {
            if child.is_text() {
                let text = child.text().unwrap_or("");
                if !in_container {
                    push_literal(&mut literal, text)?;
                } else if !is_xml_space(text) {
                    return Err(Error::format("Mixed XMP container content"));
                }
            } else if child.is_element() {
                let known = ["Seq", "Bag", "Alt"].iter().any(|name| is_rdf(child, name));
                if in_container || !known {
                    return Ok(false);
                }
                if !is_xml_space(&literal) {
                    return Err(Error::format("Mixed XMP container content"));
                }
                in_container = true;
                if !self.container(&key, child)? {
                    return Ok(false);
                }
            }
        }
        if !in_container {
            self.push(&key, literal)?;
        }
        Ok(true)
    }

    fn container(&mut self, key: &str, container: Node<'_, '_>) -> Result<bool> {
        let alternatives = is_rdf(container, "Alt");
        let mut chosen: Option<(String, bool)> = None;
        for child in container.children() {
            if child.is_text() && !is_xml_space(child.text().unwrap_or("")) {
                return Err(Error::format("Mixed XMP container content"));
            }
            if !child.is_element() {
                continue;
            }
            if !is_rdf(child, "li") || is_structured(child) {
                return Ok(false);
            }
            let Some(value) = item_literal(child)? else {
                return Ok(false);
            };
            if !alternatives {
                self.push(key, value)?;
                continue;
            }
            let default = child.attribute((XML_NS, "lang")) == Some("x-default");
            let has_default = chosen.as_ref().is_some_and(|(_, preferred)| *preferred);
            if default && has_default {
                return Err(Error::format("Duplicate XMP x-default alternative"));
            }
            if default || chosen.is_none() {
                chosen = Some((value, default));
            }
        }
        if let Some((value, _)) = chosen {
            self.push(key, value)?;
        }
        Ok(true)
    }

    fn push(&mut self, key: &str, value: String) -> Result<()> {
        let cost = key.len() + value.len() + 2;
        if cost > Limits::MAX_METADATA_BYTES.saturating_sub(self.bytes) {
            return Err(Error::limit("XMP metadata exceeds 8 MiB"));
        }
        if self.entries.len() >= Limits::MAX_METADATA_ENTRIES {
            return Err(Error::limit("XMP exceeds 4096 literal values"));
        }
        self.bytes += cost;
        self.entries.push(MetadataEntry::new(key, value));
        Ok(())
    }
}
