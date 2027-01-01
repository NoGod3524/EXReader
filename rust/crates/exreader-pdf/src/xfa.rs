// SPDX-License-Identifier: MIT

//! XFA packets, datasets read/write, template layout, preview calculations and
//! synchronized hybrid AcroForm updates.

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::text::MetadataEntry;
use roxmltree::{Document as XmlDocument, Node, ParsingOptions};

use crate::edit::{EditDocument, PdfDict, PdfValue, RevisionWriter, write_dict};
use crate::forms::{FormModel, PdfFormChange};

const XFA_NS: &str = "http://www.xfa.org/schema/xfa-data/1.0/";
const XDP_NS: &str = "http://ns.adobe.com/xdp/";
const XSI_NS: &str = "http://www.w3.org/2001/XMLSchema-instance";
const DSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
const TEMPLATE_PREFIX: &str = "http://www.xfa.org/schema/xfa-template/";
const MAX_PACKET: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 32_768;
const MAX_TEMPLATE_ELEMENTS: usize = 524_288;
const MAX_VALUES: usize = 4_096;
const MAX_PATH: usize = 4_096;

/// XFA field view kind (`exr_pdf_xfa_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfXfaKind {
    /// Text edit field.
    Text,
    /// Numeric edit field.
    Numeric,
    /// Date/time edit field.
    Date,
    /// Check button.
    Check,
    /// Choice list.
    Choice,
    /// Push button.
    Button,
    /// Signature field.
    Signature,
    /// Other/unsupported UI field.
    Other,
}

/// XFA calculation status (`exr_pdf_xfa_calculation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfXfaCalculation {
    /// No calculation script.
    Plain,
    /// Calculation evaluated successfully.
    Computed,
    /// Script uses unsupported syntax.
    Unsupported,
    /// Required data binding was unresolved.
    Unresolved,
    /// Numeric or input validation failed.
    Invalid,
}

/// XFA read-only field flag.
pub const PDF_XFA_READ_ONLY: u32 = 1;
/// XFA required field flag.
pub const PDF_XFA_REQUIRED: u32 = 2;
/// XFA hidden/excluded field flag.
pub const PDF_XFA_HIDDEN: u32 = 4;
/// XFA approximate dimension or unsupported layout feature flag.
pub const PDF_XFA_APPROXIMATE: u32 = 8;
/// XFA multiline field flag.
pub const PDF_XFA_MULTILINE: u32 = 16;
/// XFA widget-matched geometry flag.
pub const PDF_XFA_WIDGET: u32 = 32;

/// One XFA field view in template order.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfXfaField {
    /// Template field name.
    pub name: Option<String>,
    /// Scalar dataset path when bound, or `None`.
    pub path: Option<String>,
    /// Current value.
    pub value: Option<String>,
    /// Caption text.
    pub caption: Option<String>,
    /// Check button on value.
    pub on_value: Option<String>,
    /// Check button off value.
    pub off_value: Option<String>,
    /// Zero-based page index.
    pub page: usize,
    /// Maximum Unicode scalars, or `0`.
    pub max_length: usize,
    /// `[x, y, width, height]` in points from the page top-left.
    pub bounds: [f64; 4],
    /// Field kind.
    pub kind: PdfXfaKind,
    /// Calculation status.
    pub calculation: PdfXfaCalculation,
    /// Combined `PDF_XFA_*` flags.
    pub flags: u32,
    /// Full SOM template path.
    pub template_path: Option<String>,
}

/// Read simple XFA dataset leaves from a single XDP stream or packet array.
pub fn read_xfa(data: &[u8], control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
    read_xfa_bytes(data, control)
}

pub(crate) fn read_xfa_bytes(
    data: &[u8],
    control: Option<&Control<'_>>,
) -> Result<Vec<MetadataEntry>> {
    check_cancelled(control)?;
    let mut doc = EditDocument::open_unencrypted(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let catalog = doc.catalog()?;
    let catalog_dict = catalog
        .as_dict()
        .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
        .clone();
    let Some(form_raw) = catalog_dict.get(b"AcroForm").cloned() else {
        return Ok(Vec::new());
    };
    let form_value = doc.resolve(&form_raw)?;
    if form_value.is_null() {
        return Ok(Vec::new());
    }
    let form = form_value
        .as_dict()
        .ok_or_else(|| Error::format("PDF AcroForm is not a dictionary"))?
        .clone();
    let Some(stream_raw) = packet_stream(&mut doc, &form, "datasets", false, control)? else {
        return Ok(Vec::new());
    };
    let stream = doc.resolve(&stream_raw)?;
    let xml = doc.stream_bytes(&stream)?;
    if xml.len() > MAX_PACKET {
        return Err(Error::limit("XFA packet exceeds 8 MiB"));
    }
    let parsed = parse_dataset_xml(&xml, control)?;
    Ok(parsed
        .leaves
        .into_iter()
        .map(|leaf| MetadataEntry::new(leaf.path, leaf.value))
        .collect())
}

pub(crate) fn read_xfa_document_bytes(
    data: &[u8],
    control: Option<&Control<'_>>,
) -> Result<Vec<MetadataEntry>> {
    check_cancelled(control)?;
    let mut doc = EditDocument::open(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let catalog = doc.catalog()?;
    let catalog_dict = catalog
        .as_dict()
        .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
        .clone();
    let Some(form_raw) = catalog_dict.get(b"AcroForm").cloned() else {
        return Ok(Vec::new());
    };
    let form_value = doc.resolve(&form_raw)?;
    if form_value.is_null() {
        return Ok(Vec::new());
    }
    let form = form_value
        .as_dict()
        .ok_or_else(|| Error::format("PDF AcroForm is not a dictionary"))?
        .clone();
    let Some(stream_raw) = packet_stream(&mut doc, &form, "datasets", false, control)? else {
        return Ok(Vec::new());
    };
    let stream = doc.resolve(&stream_raw)?;
    let xml = doc.stream_bytes(&stream)?;
    if xml.len() > MAX_PACKET {
        return Err(Error::limit("XFA packet exceeds 8 MiB"));
    }
    let parsed = parse_dataset_xml(&xml, control)?;
    Ok(parsed
        .leaves
        .into_iter()
        .map(|leaf| MetadataEntry::new(leaf.path, leaf.value))
        .collect())
}

fn packet_stream(
    doc: &mut EditDocument<'_>,
    form: &PdfDict,
    wanted: &str,
    writing: bool,
    control: Option<&Control<'_>>,
) -> Result<Option<PdfValue>> {
    let Some(xfa_raw) = form.get(b"XFA").cloned() else {
        return Ok(None);
    };
    let xfa = doc.resolve(&xfa_raw)?;
    if xfa.is_null() {
        return Ok(None);
    }
    if xfa.as_stream().is_some() {
        return Ok(Some(xfa_raw));
    }
    let items = xfa
        .as_array()
        .ok_or_else(|| Error::format("Expected an XFA stream or packet array"))?;
    let mut pairs = 0usize;
    let mut found = None;
    let mut index = 0usize;
    while index < items.len() {
        pairs += 1;
        if pairs > 256 {
            return Err(Error::limit("XFA packet count limit"));
        }
        let Some(stream_raw) = items.get(index + 1).cloned() else {
            return Err(Error::format("Incomplete XFA packet pair"));
        };
        let name_value = doc.resolve(&items[index])?;
        let name_bytes = name_value
            .as_string_bytes()
            .ok_or_else(|| Error::format("Invalid XFA packet name"))?;
        if name_bytes == wanted.as_bytes() {
            if found.is_some() {
                return Err(Error::format(format!("Duplicate XFA {wanted} packet")));
            }
            let stream = doc.resolve(&stream_raw)?;
            if stream.as_stream().is_none() {
                return Err(Error::format(format!("XFA {wanted} requires a stream")));
            }
            found = Some(stream_raw);
        } else if writing && name_bytes == b"signature" {
            return Err(Error::unsupported("Cannot edit signed XFA XML"));
        }
        index += 2;
    }
    check_cancelled(control)?;
    Ok(found)
}

#[derive(Debug, Clone)]
struct XfaLeaf {
    path: String,
    value: String,
    range: (usize, usize),
    opaque: bool,
    self_closing: bool,
    tag_name: String,
    open_end: usize,
    close_start: usize,
}

struct ParsedDataset {
    leaves: Vec<XfaLeaf>,
}

fn parse_dataset_xml(xml: &[u8], control: Option<&Control<'_>>) -> Result<ParsedDataset> {
    if xml.is_empty() || xml.contains(&0) {
        return Err(Error::unsupported("Expected UTF-8 XFA XML"));
    }
    if xml.len() > MAX_PACKET {
        return Err(Error::limit("XFA packet exceeds 8 MiB"));
    }
    let text =
        std::str::from_utf8(xml).map_err(|_| Error::unsupported("Expected UTF-8 XFA XML"))?;
    if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return Err(Error::format("XFA document types are not allowed"));
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 65_536,
        entity_resolver: None,
    };
    let document = XmlDocument::parse_with_options(text, options)
        .map_err(|_| Error::format("Malformed XFA XML"))?;
    check_cancelled(control)?;
    let root = document.root_element();
    let is_xdp = root.tag_name().namespace() == Some(XDP_NS) && root.tag_name().name() == "xdp";
    let mut datasets = None;
    if is_xdp {
        for child in root.children().filter(Node::is_element) {
            if child.tag_name().namespace() == Some(XFA_NS) && child.tag_name().name() == "datasets"
            {
                if datasets.is_some() {
                    return Err(Error::format("Duplicate XFA datasets packet"));
                }
                datasets = Some(child);
            }
        }
    } else if root.tag_name().namespace() == Some(XFA_NS) && root.tag_name().name() == "datasets" {
        datasets = Some(root);
    }
    let Some(datasets) = datasets else {
        return Err(Error::format("Missing XFA datasets element"));
    };
    let mut data = None;
    for child in datasets.children().filter(Node::is_element) {
        if child.tag_name().namespace() == Some(XFA_NS) && child.tag_name().name() == "data" {
            if data.is_some() {
                return Err(Error::format("Duplicate XFA data root"));
            }
            data = Some(child);
        }
    }
    let Some(data) = data else {
        return Ok(ParsedDataset { leaves: Vec::new() });
    };
    let mut state = DatasetState {
        xml: text,
        leaves: Vec::new(),
        nodes: 0,
        bytes: 0,
        control,
    };
    state.walk_group(data, "", 0)?;
    Ok(ParsedDataset {
        leaves: state.leaves,
    })
}

struct DatasetState<'a> {
    xml: &'a str,
    leaves: Vec<XfaLeaf>,
    nodes: usize,
    bytes: usize,
    control: Option<&'a Control<'a>>,
}

impl DatasetState<'_> {
    fn walk_group(&mut self, parent: Node<'_, '_>, prefix: &str, depth: usize) -> Result<()> {
        if depth >= MAX_DEPTH {
            return Err(Error::limit("XFA XML tree limit"));
        }
        let mut occurrences: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for child in parent.children().filter(Node::is_element) {
            if depth + 1 >= MAX_DEPTH {
                return Err(Error::limit("XFA XML tree limit"));
            }
            self.nodes += 1;
            if self.nodes > MAX_NODES {
                return Err(Error::limit("XFA XML tree limit"));
            }
            if self.nodes.is_multiple_of(256) {
                check_cancelled(self.control)?;
            }
            let local = child.tag_name().name();
            if local == "Signature" && child.tag_name().namespace() == Some(DSIG_NS) {
                return Err(Error::unsupported("Signed XFA XML cannot be updated"));
            }
            if local.len() > 1024 {
                return Err(Error::limit("XFA component name too long"));
            }
            let occurrence = occurrences.entry(local.to_owned()).or_insert(0);
            let index = *occurrence;
            *occurrence += 1;
            let skip = inherited_skip(child)
                || child.attributes().any(|attr| {
                    attr.namespace() == Some(XFA_NS)
                        && attr.name() == "contentType"
                        && attr.value() != "text/plain"
                });
            if skip {
                continue;
            }
            let mut key = String::from(prefix);
            if !key.is_empty() {
                key.push('.');
            }
            for ch in local.chars() {
                if ch == '.' {
                    key.push('\\');
                }
                key.push(ch);
            }
            key.push('[');
            key.push_str(&index.to_string());
            key.push(']');
            if key.len() > 65_536 {
                return Err(Error::limit("XFA path too long"));
            }
            let has_element_child = child.children().any(|node| node.is_element());
            let group = has_element_child
                || child.attributes().any(|attr| {
                    attr.namespace() == Some(XFA_NS)
                        && attr.name() == "dataNode"
                        && attr.value() == "dataGroup"
                });
            if group {
                self.walk_group(child, &key, depth + 1)?;
                continue;
            }
            if self.leaves.len() >= MAX_VALUES {
                return Err(Error::limit("XFA field count or text budget exceeded"));
            }
            let value = collect_node_text(child);
            if value.len() > 65_536 {
                return Err(Error::limit("XFA value exceeds 64 KiB"));
            }
            let charge = key.len() + value.len() + 2;
            if charge > MAX_PACKET.saturating_sub(self.bytes) {
                return Err(Error::limit("XFA field count or text budget exceeded"));
            }
            self.bytes += charge;
            let opaque = child.attributes().any(|attr| {
                attr.namespace() == Some(XSI_NS)
                    && attr.name() == "nil"
                    && matches!(attr.value(), "true" | "1")
            }) || child
                .children()
                .any(|node| node.is_comment() || node.is_pi());
            let range = child.range();
            let (open_end, self_closing) = start_tag_info(self.xml, range.start, range.end)?;
            let close_start = if self_closing {
                open_end
            } else {
                find_close_tag_start(self.xml, range.start, range.end)
                    .ok_or_else(|| Error::format("Invalid XFA leaf tag"))?
            };
            let tag_name = self.xml[range.start + 1..]
                .chars()
                .take_while(|ch| !ch.is_whitespace() && *ch != '/' && *ch != '>')
                .collect::<String>();
            self.leaves.push(XfaLeaf {
                path: key,
                value,
                range: (range.start, range.end),
                opaque,
                self_closing,
                tag_name,
                open_end,
                close_start,
            });
        }
        Ok(())
    }
}

fn inherited_skip(node: Node<'_, '_>) -> bool {
    let mut current = node.parent();
    while let Some(parent) = current {
        if parent.is_element()
            && parent.attributes().any(|attr| {
                attr.namespace() == Some(XFA_NS)
                    && attr.name() == "contentType"
                    && attr.value() != "text/plain"
            })
        {
            return true;
        }
        current = parent.parent();
    }
    false
}

fn collect_node_text(node: Node<'_, '_>) -> String {
    let mut out = String::new();
    for child in node.children() {
        if child.is_text()
            && let Some(text) = child.text()
        {
            out.push_str(text);
        }
    }
    out
}

fn start_tag_info(xml: &str, start: usize, end: usize) -> Result<(usize, bool)> {
    let bytes = xml.as_bytes();
    let mut index = start;
    let mut quote = None;
    while index < end {
        let byte = bytes[index];
        if let Some(q) = quote {
            if byte == q {
                quote = None;
            }
        } else if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
        } else if byte == b'>' {
            let self_closing = index > start && bytes[index - 1] == b'/';
            return Ok((index + 1, self_closing));
        }
        index += 1;
    }
    Err(Error::format("Invalid XFA start tag"))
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

fn validate_xml_text(text: &str) -> Result<()> {
    if text.chars().any(|ch| {
        let code = u32::from(ch);
        code == 0xfffe
            || code == 0xffff
            || (code < 0x20 && !matches!(code, 0x09 | 0x0a | 0x0d))
            || (0xd800..=0xdfff).contains(&code)
    }) {
        return Err(Error::encoding("Invalid XML character in XFA field"));
    }
    Ok(())
}

fn escape_xml_text(out: &mut Vec<u8>, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.extend_from_slice(b"&amp;"),
            '<' => out.extend_from_slice(b"&lt;"),
            '>' => out.extend_from_slice(b"&gt;"),
            '\r' => out.extend_from_slice(b"&#xD;"),
            _ => {
                let mut buffer = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
}

/// Prepared dataset packet revision for a hybrid/XFA write.
pub(crate) struct PreparedXfa {
    pub(crate) stream_dict: PdfDict,
    pub(crate) xml: Vec<u8>,
    pub(crate) xfa_raw: PdfValue,
    pub(crate) array_slot: Option<usize>,
}

pub(crate) fn prepare_xfa(
    doc: &mut EditDocument<'_>,
    model: &FormModel,
    changes: &[PdfFormChange],
    control: Option<&Control<'_>>,
) -> Result<PreparedXfa> {
    let acroform = model
        .acroform
        .as_ref()
        .ok_or_else(|| Error::argument("No XFA data packet"))?;
    if !model.fields.is_empty() && acroform.contains(b"CO") {
        return Err(Error::unsupported(
            "XFA form also requires AcroForm calculation",
        ));
    }
    let xfa_raw = acroform
        .get(b"XFA")
        .cloned()
        .ok_or_else(|| Error::argument("No XFA data packet"))?;
    let xfa_resolved = doc.resolve(&xfa_raw)?;
    let (stream_raw, array_slot) = if xfa_resolved.as_stream().is_some() {
        (xfa_raw.clone(), None)
    } else {
        let items = xfa_resolved
            .as_array()
            .ok_or_else(|| Error::format("Expected an XFA stream or packet array"))?
            .to_vec();
        let mut found = None;
        let mut index = 0usize;
        while index < items.len() {
            let Some(stream) = items.get(index + 1) else {
                return Err(Error::format("Incomplete XFA packet pair"));
            };
            let name = doc.resolve(&items[index])?;
            let name_bytes = name
                .as_string_bytes()
                .ok_or_else(|| Error::format("Invalid XFA packet name"))?;
            if name_bytes == b"signature" {
                return Err(Error::unsupported("Cannot edit signed XFA XML"));
            }
            if name_bytes == b"datasets" {
                if found.is_some() {
                    return Err(Error::format("Duplicate XFA datasets packet"));
                }
                let resolved = doc.resolve(stream)?;
                if resolved.as_stream().is_none() {
                    return Err(Error::format("XFA datasets requires a stream"));
                }
                found = Some((stream.clone(), Some(index + 1)));
            }
            index += 2;
        }
        found.ok_or_else(|| Error::argument("No XFA data packet"))?
    };
    let stream = doc.resolve(&stream_raw)?;
    let stream_data = stream
        .as_stream()
        .ok_or_else(|| Error::format("Missing XFA stream"))?;
    if stream_data.dict.contains(b"F") || stream_data.dict.contains(b"Params") {
        return Err(Error::unsupported(
            "XFA data requires external file or checksum",
        ));
    }
    let xml = doc.stream_bytes(&stream)?;
    if xml.len() > MAX_PACKET {
        return Err(Error::limit("XFA packet exceeds 8 MiB"));
    }
    let mut old_values = std::collections::HashMap::new();
    if !model.fields.is_empty() {
        for change in changes {
            let Some(field) = model.fields.iter().find(|field| field.name == change.name) else {
                return Err(Error::argument("PDF form field was not found"));
            };
            let old = field.values.first().cloned().unwrap_or_default();
            old_values.insert(change.name.clone(), old);
        }
    }
    let parsed = parse_dataset_xml(&xml, control)?;
    let mut edits = Vec::new();
    for (index, change) in changes.iter().enumerate() {
        if let Some(v) = change.values.first() {
            validate_xml_text(v)?;
        }
        if changes[..index]
            .iter()
            .any(|prior| prior.name == change.name)
        {
            return Err(Error::argument("Unknown XFA data path"));
        }
        let leaf = parsed
            .leaves
            .iter()
            .find(|leaf| leaf.path == change.name)
            .ok_or_else(|| Error::argument("Unknown XFA data path"))?;
        if leaf.opaque {
            return Err(Error::unsupported("Cannot replace structured XFA data"));
        }
        if let Some(old) = old_values.get(&change.name)
            && old != &leaf.value
        {
            return Err(Error::unsupported("XFA and AcroForm values disagree"));
        }
        let value = change.values.first().cloned().unwrap_or_default();
        let mut replacement = Vec::new();
        if leaf.self_closing {
            let open_end = leaf.open_end;
            let start = leaf.range.0;
            let tag_end = open_end - 1; // index of '>'
            let slash = tag_end - 1; // index of '/'
            replacement.extend_from_slice(&xml[start..slash]);
            replacement.push(b'>');
            escape_xml_text(&mut replacement, &value);
            replacement.extend_from_slice(b"</");
            replacement.extend_from_slice(leaf.tag_name.as_bytes());
            replacement.push(b'>');
            edits.push((start, leaf.range.1, replacement));
        } else {
            replacement.extend_from_slice(&xml[leaf.range.0..leaf.open_end]);
            escape_xml_text(&mut replacement, &value);
            replacement.extend_from_slice(&xml[leaf.close_start..leaf.range.1]);
            edits.push((leaf.range.0, leaf.range.1, replacement));
        }
    }
    edits.sort_by_key(|(start, _, _)| *start);
    let mut out = Vec::with_capacity(xml.len() + 64);
    let mut cursor = 0usize;
    for (start, end, replacement) in edits {
        if start < cursor || end > xml.len() || end < start {
            return Err(Error::format("Invalid XFA text span"));
        }
        out.extend_from_slice(&xml[cursor..start]);
        out.extend_from_slice(&replacement);
        cursor = end;
    }
    out.extend_from_slice(&xml[cursor..]);
    if out.len() > MAX_PACKET {
        return Err(Error::limit("Written XFA exceeds 8 MiB"));
    }
    check_cancelled(control)?;
    Ok(PreparedXfa {
        stream_dict: stream_data.dict.clone(),
        xml: out,
        xfa_raw,
        array_slot,
    })
}

/// Append a new XFA stream object and return the replacement `/XFA` value.
pub(crate) fn write_prepared_xfa_stream(
    writer: &mut RevisionWriter<'_>,
    doc: &mut EditDocument<'_>,
    prepared: &PreparedXfa,
    control: Option<&Control<'_>>,
) -> Result<PdfValue> {
    let stream_id = writer.reserve_id()?;
    let mut dict = prepared.stream_dict.clone();
    for key in [b"Length".as_slice(), b"Filter", b"DecodeParms", b"DL"] {
        dict.remove(key);
    }
    let mut body = Vec::new();
    write_dict(&mut body, &dict, doc.input(), &[]);
    body.truncate(body.len().saturating_sub(2));
    body.extend_from_slice(format!(" /Length {} >>\nstream\n", prepared.xml.len()).as_bytes());
    body.extend_from_slice(&prepared.xml);
    body.extend_from_slice(b"\nendstream");
    writer.append_object(stream_id, 0, &body)?;
    check_cancelled(control)?;
    let stream_ref = PdfValue::reference(stream_id, 0);
    if let Some(slot) = prepared.array_slot {
        let resolved = doc.resolve(&prepared.xfa_raw)?;
        let mut items = resolved
            .as_array()
            .ok_or_else(|| Error::format("Expected an XFA packet array"))?
            .to_vec();
        let item = items
            .get_mut(slot)
            .ok_or_else(|| Error::format("Invalid XFA packet slot"))?;
        *item = stream_ref;
        Ok(PdfValue::array(items))
    } else {
        Ok(stream_ref)
    }
}

/// Read an XFA template field view in template order from raw PDF bytes.
pub fn xfa_layout_read(data: &[u8], control: Option<&Control<'_>>) -> Result<Vec<PdfXfaField>> {
    layout_snapshot_bytes(data, None, false, control, true)
}

/// Apply XFA datasets path edits as an incremental revision.
pub fn write_xfa(
    data: &[u8],
    changes: &[PdfFormChange],
    options: Option<&crate::forms::PdfFormWriteOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    crate::forms::write_forms_internal(
        crate::forms::FormWriteMode::Xfa,
        data,
        changes,
        options,
        control,
    )
}

pub(crate) fn xfa_layout_document_bytes(
    data: &[u8],
    control: Option<&Control<'_>>,
) -> Result<Vec<PdfXfaField>> {
    layout_snapshot_bytes(data, None, false, control, false)
}

pub(crate) fn xfa_preview_document_bytes(
    data: &[u8],
    changes: &[PdfFormChange],
    control: Option<&Control<'_>>,
) -> Result<Vec<PdfXfaField>> {
    layout_snapshot_bytes(data, Some(changes), true, control, false)
}

pub(crate) fn xfa_write_calculated_bytes(
    data: &[u8],
    changes: &[PdfFormChange],
    options: Option<&crate::forms::PdfFormWriteOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    if changes.is_empty() || changes.len() > MAX_VALUES {
        return Err(Error::argument("Invalid XFA calculated update"));
    }
    let fields = layout_snapshot_bytes(data, Some(changes), false, control, true)?;
    let mut plan: Vec<PdfFormChange> = changes.to_vec();
    for field in &fields {
        if field.calculation == PdfXfaCalculation::Computed
            && let Some(path) = &field.path
        {
            plan.push(PdfFormChange {
                name: path.clone(),
                values: vec![field.value.clone().unwrap_or_default()],
            });
        }
    }
    crate::forms::write_forms_internal(
        crate::forms::FormWriteMode::Xfa,
        data,
        &plan,
        options,
        control,
    )
}

/// Apply XFA edits and derived calculations as one incremental revision.
pub fn write_xfa_calculated(
    data: &[u8],
    changes: &[PdfFormChange],
    options: Option<&crate::forms::PdfFormWriteOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    xfa_write_calculated_bytes(data, changes, options, control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Container,
    Field,
    Draw,
    PageSet,
    Area,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutMode {
    Position,
    TopBottom,
    LeftRight,
    RightLeft,
    Row,
    Table,
    ReverseRow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindMode {
    Default,
    None,
    Global,
    Ref,
}

#[derive(Debug, Clone)]
struct Element {
    role: Role,
    name: String,
    reference: Option<String>,
    value: Option<String>,
    caption: Option<String>,
    script: Option<String>,
    on: Option<String>,
    off: Option<String>,
    widths: Option<String>,
    master: Option<String>,
    ready: Option<String>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    min_h: f64,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    layout: LayoutMode,
    binding: BindMode,
    flags: u32,
    language: u8,
    start: usize,
    end: usize,
    index: usize,
    data_index: usize,
    minimum: u32,
    initial: u32,
    maximum: u32,
    span: u32,
    max_length: usize,
    exclude: bool,
    keep: bool,
    before: bool,
    after: bool,
    kind: PdfXfaKind,
    children_counters: [u32; 2],
}

impl Element {
    fn new(role: Role, start: usize) -> Self {
        Self {
            role,
            name: String::new(),
            reference: None,
            value: None,
            caption: None,
            script: None,
            on: None,
            off: None,
            widths: None,
            master: None,
            ready: None,
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            min_h: 0.0,
            left: 0.0,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
            layout: LayoutMode::Position,
            binding: BindMode::Default,
            flags: 0,
            language: 0,
            start,
            end: start + 1,
            index: 0,
            data_index: 0,
            minimum: 1,
            initial: 1,
            maximum: 1,
            span: 1,
            max_length: 0,
            exclude: false,
            keep: false,
            before: false,
            after: false,
            kind: PdfXfaKind::Text,
            children_counters: [0, 0],
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Sheet {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    start: f64,
}

#[derive(Debug, Clone)]
struct Formula {
    script: Option<String>,
    language: u8,
    state: u8,
}

struct LayoutState<'a> {
    nodes: Vec<Element>,
    sheets: [Sheet; 64],
    page_area: usize,
    has_master: bool,
    visits: usize,
    measuring: bool,
    master_page: usize,
    master_count: usize,
    fields: Vec<PdfXfaField>,
    formulas: Vec<Formula>,
    values: Vec<MetadataEntry>,
    control: Option<&'a Control<'a>>,
    bytes: usize,
}

fn template_name(node: Node<'_, '_>) -> bool {
    match node.tag_name().namespace() {
        None => true,
        Some(namespace) => namespace.starts_with(TEMPLATE_PREFIX) && namespace.ends_with('/'),
    }
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    node.attributes()
        .find(|attribute| attribute.namespace().is_none() && attribute.name() == name)
        .map_or("", |attribute| attribute.value())
}

fn parse_number_attr(text: &str, fallback: u32) -> u32 {
    if text.is_empty() {
        return fallback;
    }
    let mut value = 0u32;
    for ch in text.chars() {
        if !ch.is_ascii_digit() || value > 100_000 {
            return fallback;
        }
        value = value * 10 + ch.to_digit(10).unwrap_or(0);
    }
    value
}

fn measure_attr(text: &str, flags: &mut u32) -> f64 {
    if text.is_empty() {
        return 0.0;
    }
    let bytes = text.as_bytes();
    let mut end = 0usize;
    if end < bytes.len() && matches!(bytes[end], b'+' | b'-') {
        end += 1;
    }
    let mut digits = 0;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
        digits += 1;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        *flags |= PDF_XFA_APPROXIMATE;
        return 0.0;
    }
    let Ok(mut value) = text[..end].parse::<f64>() else {
        *flags |= PDF_XFA_APPROXIMATE;
        return 0.0;
    };
    match &text[end..] {
        "pt" => {}
        // XFA measurements without a unit are inches.
        "" | "in" => value *= 72.0,
        "mm" => value *= 72.0 / 25.4,
        "cm" => value *= 72.0 / 2.54,
        "px" => value *= 0.75,
        _ => {
            *flags |= PDF_XFA_APPROXIMATE;
            return 0.0;
        }
    }
    if !value.is_finite() || value.abs() > 1_000_000.0 {
        *flags |= PDF_XFA_APPROXIMATE;
        0.0
    } else {
        value
    }
}

fn layout_mode(text: &str, flags: &mut u32) -> LayoutMode {
    match text {
        "" | "position" => LayoutMode::Position,
        "tb" => LayoutMode::TopBottom,
        "lr-tb" => LayoutMode::LeftRight,
        "rl-tb" => LayoutMode::RightLeft,
        "row" => LayoutMode::Row,
        "table" => LayoutMode::Table,
        "rl-row" => LayoutMode::ReverseRow,
        _ => {
            *flags |= PDF_XFA_APPROXIMATE;
            LayoutMode::Position
        }
    }
}

fn text_content(node: Node<'_, '_>) -> Result<Option<String>> {
    // Markup inside a scalar is not part of its value.
    let mut out = String::new();
    for child in node.children().filter(Node::is_text) {
        let text = child.text().unwrap_or_default();
        if text.len() > 65_536 - out.len() {
            return Err(Error::limit("XFA field text limit"));
        }
        out.push_str(text);
    }
    Ok(Some(out))
}

/// The element children that belong to the template namespace.
fn template_children<'a, 'input>(node: Node<'a, 'input>) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(|child| child.is_element() && template_name(*child))
}

/// Bound the whole packet before recursing into its template.
fn check_template_tree(root: Node<'_, '_>, control: Option<&Control<'_>>) -> Result<()> {
    let mut pending = vec![(root, 1usize)];
    let mut count = 0usize;
    while let Some((node, depth)) = pending.pop() {
        count += 1;
        if depth > 64 || count > MAX_TEMPLATE_ELEMENTS {
            return Err(Error::limit("XFA template XML limit"));
        }
        if count.is_multiple_of(4096) {
            check_cancelled(control)?;
        }
        pending.extend(
            node.children()
                .filter(Node::is_element)
                .map(|child| (child, depth + 1)),
        );
    }
    Ok(())
}

struct TemplateParser {
    nodes: Vec<Element>,
    sheets: [Sheet; 64],
    page_area: usize,
    // Whether the current page area already has its content area.
    content: bool,
    bytes: usize,
}

impl TemplateParser {
    fn charge(&mut self, amount: usize) -> Result<()> {
        if amount > MAX_PACKET.saturating_sub(self.bytes) {
            return Err(Error::limit("XFA snapshot size limit"));
        }
        self.bytes += amount;
        Ok(())
    }

    fn copy_opt(&mut self, value: &str) -> Result<Option<String>> {
        if value.is_empty() {
            return Ok(None);
        }
        self.charge(value.len() + 1)?;
        Ok(Some(value.to_owned()))
    }

    fn add_element(
        &mut self,
        node: Node<'_, '_>,
        role: Role,
        parent_index: usize,
        parent_is_template: bool,
    ) -> Result<usize> {
        if self.nodes.len() >= MAX_NODES {
            return Err(Error::limit("XFA template node limit"));
        }
        let mut start = if parent_is_template {
            0
        } else {
            parent_index + 1
        };
        if start > 0
            && let Some(previous) = self.nodes.get(start - 1)
            && previous.name.is_empty()
            && previous.role == Role::Container
        {
            start = previous.start;
        }
        let name = attr(node, "name");
        if name.len() > 1024 {
            return Err(Error::limit("XFA name limit"));
        }
        let mut element = Element::new(role, start);
        name.clone_into(&mut element.name);
        self.charge(name.len() + 1)?;
        let mut flags = 0u32;
        let layout_text = attr(node, "layout");
        element.layout = layout_mode(layout_text, &mut flags);
        element.x = measure_attr(attr(node, "x"), &mut flags);
        element.y = measure_attr(attr(node, "y"), &mut flags);
        element.w = measure_attr(attr(node, "w"), &mut flags);
        element.h = measure_attr(attr(node, "h"), &mut flags);
        if element.w <= 0.0 {
            element.w = measure_attr(attr(node, "minW"), &mut flags);
        }
        if element.h <= 0.0 {
            element.min_h = measure_attr(attr(node, "minH"), &mut flags);
            if role != Role::Container {
                element.h = element.min_h;
            }
        }
        let access = attr(node, "access");
        let presence = attr(node, "presence");
        let columns = attr(node, "columnWidths");
        if !columns.is_empty() {
            element.widths = self.copy_opt(columns)?;
        }
        element.span = if attr(node, "colSpan") == "-1" {
            4096
        } else {
            parse_number_attr(attr(node, "colSpan"), 1)
        };
        if !access.is_empty() && access != "open" {
            flags |= PDF_XFA_READ_ONLY;
        }
        if presence == "inactive" || presence == "hidden" {
            element.exclude = true;
        }
        if element.exclude || presence == "invisible" {
            flags |= PDF_XFA_HIDDEN;
        }
        let anchor = attr(node, "anchorType");
        if !attr(node, "use").is_empty()
            || !attr(node, "usehref").is_empty()
            || parse_number_attr(attr(node, "rotate"), 0) != 0
            || (!anchor.is_empty() && anchor != "topLeft")
        {
            flags |= PDF_XFA_APPROXIMATE;
        }
        element.flags = flags;
        let index = self.nodes.len();
        self.nodes.push(element);
        self.parse_children(node, index, role)?;
        self.nodes[index].end = self.nodes.len();
        Ok(index)
    }

    fn parse_children(&mut self, node: Node<'_, '_>, index: usize, role: Role) -> Result<()> {
        for child in node.children().filter(Node::is_element) {
            self.parse_child(child, index, role)?;
        }
        Ok(())
    }

    fn parse_child(&mut self, node: Node<'_, '_>, index: usize, parent_role: Role) -> Result<()> {
        let local = node.tag_name().name();
        match parent_role {
            Role::Container | Role::Area | Role::Field | Role::Draw => {
                if template_name(node)
                    && matches!(
                        local,
                        "subform" | "subformSet" | "exclGroup" | "field" | "draw" | "pageSet"
                    )
                    && matches!(parent_role, Role::Container | Role::Area)
                {
                    let role = match local {
                        "field" => Role::Field,
                        "draw" => Role::Draw,
                        "pageSet" => Role::PageSet,
                        _ => Role::Container,
                    };
                    self.add_element(node, role, index, false)?;
                    return Ok(());
                }
                if !template_name(node) {
                    return Ok(());
                }
                match parent_role {
                    Role::Container | Role::Field | Role::Draw => {
                        self.parse_control_child(node, index, parent_role)?;
                        Ok(())
                    }
                    Role::Area => {
                        // Only the first content area configures the sheet.
                        // It replaces the medium in either document order.
                        if self.content {
                            return Ok(());
                        }
                        let sheet_index = self.page_area.saturating_sub(1).min(63);
                        let sheet = &mut self.sheets[sheet_index];
                        let mut flags = 0u32;
                        if local == "medium" {
                            let landscape = attr(node, "orientation") == "landscape";
                            let (w, h) = if landscape {
                                ("long", "short")
                            } else {
                                ("short", "long")
                            };
                            sheet.w = measure_attr(attr(node, w), &mut flags);
                            sheet.h = measure_attr(attr(node, h), &mut flags);
                        } else if local == "contentArea" {
                            self.content = true;
                            sheet.x = measure_attr(attr(node, "x"), &mut flags);
                            sheet.y = measure_attr(attr(node, "y"), &mut flags);
                            sheet.w = measure_attr(attr(node, "w"), &mut flags);
                            sheet.h = measure_attr(attr(node, "h"), &mut flags);
                        }
                        Ok(())
                    }
                    Role::PageSet => Ok(()),
                }
            }
            Role::PageSet => {
                if template_name(node) && local == "pageArea" {
                    if self.page_area == 64 {
                        return Err(Error::limit("XFA page area limit"));
                    }
                    self.page_area += 1;
                    self.content = false;
                    self.add_element(node, Role::Area, index, false)?;
                }
                Ok(())
            }
        }
    }

    fn parse_control_child(
        &mut self,
        node: Node<'_, '_>,
        index: usize,
        parent_role: Role,
    ) -> Result<()> {
        let local = node.tag_name().name();
        match local {
            "occur" => {
                let minimum = parse_number_attr(attr(node, "min"), 1);
                let initial = parse_number_attr(attr(node, "initial"), minimum);
                let maximum = if attr(node, "max") == "-1" {
                    MAX_VALUES as u32
                } else {
                    parse_number_attr(attr(node, "max"), 1)
                };
                if minimum as usize > MAX_VALUES || initial as usize > MAX_VALUES {
                    return Err(Error::limit("XFA initial occurrence limit"));
                }
                let element = &mut self.nodes[index];
                element.minimum = minimum;
                element.initial = initial;
                element.maximum = maximum;
            }
            "bind" => {
                let match_text = attr(node, "match");
                match match_text {
                    "none" => self.nodes[index].binding = BindMode::None,
                    "global" => self.nodes[index].binding = BindMode::Global,
                    "dataRef" => {
                        self.nodes[index].binding = BindMode::Ref;
                        let reference = attr(node, "ref");
                        if reference.is_empty() {
                            self.nodes[index].reference = None;
                        } else {
                            self.charge(reference.len() + 1)?;
                            self.nodes[index].reference = Some(reference.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            "margin" if parent_role == Role::Container => {
                let mut flags = self.nodes[index].flags;
                let top = measure_attr(attr(node, "topInset"), &mut flags);
                let left = measure_attr(attr(node, "leftInset"), &mut flags);
                let bottom = measure_attr(attr(node, "bottomInset"), &mut flags);
                let right = measure_attr(attr(node, "rightInset"), &mut flags);
                let element = &mut self.nodes[index];
                element.top = top;
                element.left = left;
                element.bottom = bottom;
                element.right = right;
                element.flags = flags;
            }
            "keep" => {
                let intact = attr(node, "intact");
                self.nodes[index].keep = intact == "pageArea" || intact == "contentArea";
            }
            "breakBefore" if attr(node, "targetType") == "pageArea" => {
                self.nodes[index].before = true;
            }
            "breakAfter" if attr(node, "targetType") == "pageArea" => {
                self.nodes[index].after = true;
            }
            "break" => {
                self.nodes[index].before = attr(node, "before") == "pageArea";
                self.nodes[index].after = attr(node, "after") == "pageArea";
            }
            _ if parent_role == Role::Field => match local {
                "ui" => {
                    self.parse_ui(node, index);
                }
                "value" => {
                    for child in template_children(node) {
                        if matches!(
                            child.tag_name().name(),
                            "text"
                                | "integer"
                                | "decimal"
                                | "float"
                                | "date"
                                | "dateTime"
                                | "boolean"
                        ) {
                            self.nodes[index].max_length =
                                parse_number_attr(attr(child, "maxChars"), 0) as usize;
                            if self.nodes[index].value.is_none() {
                                self.nodes[index].value = text_content(child)?;
                                if let Some(value) = &self.nodes[index].value {
                                    self.charge(value.len() + 1)?;
                                }
                            }
                        }
                    }
                }
                "caption" => {
                    for child in template_children(node) {
                        if child.tag_name().name() == "value" {
                            for text_node in template_children(child) {
                                if text_node.tag_name().name() == "text"
                                    && self.nodes[index].caption.is_none()
                                {
                                    self.nodes[index].caption = text_content(text_node)?;
                                    if let Some(value) = &self.nodes[index].caption {
                                        self.charge(value.len() + 1)?;
                                    }
                                }
                            }
                        }
                    }
                }
                "items" => {
                    for child in template_children(node) {
                        if matches!(child.tag_name().name(), "text" | "integer" | "boolean") {
                            let value = text_content(child)?;
                            if let Some(value) = value {
                                if self.nodes[index].on.is_none() {
                                    self.charge(value.len() + 1)?;
                                    self.nodes[index].on = Some(value);
                                } else if self.nodes[index].off.is_none() {
                                    self.charge(value.len() + 1)?;
                                    self.nodes[index].off = Some(value);
                                }
                            }
                        }
                    }
                }
                "calculate" => {
                    if self.nodes[index].script.is_none() {
                        for child in template_children(node) {
                            if child.tag_name().name() == "script" {
                                let mime = attr(child, "contentType");
                                self.nodes[index].language =
                                    if mime.is_empty() || mime == "application/x-formcalc" {
                                        1
                                    } else if mime == "application/x-javascript" {
                                        2
                                    } else {
                                        3
                                    };
                                let script = text_content(child)?.unwrap_or_default();
                                self.charge(script.len() + 1)?;
                                self.nodes[index].script = Some(script);
                                break;
                            }
                        }
                    }
                }
                "event" if attr(node, "ref") == "$layout" && attr(node, "activity") == "ready" => {
                    for child in template_children(node) {
                        if child.tag_name().name() == "script"
                            && attr(child, "contentType") == "application/x-javascript"
                            && self.nodes[index].ready.is_none()
                        {
                            let ready = text_content(child)?.unwrap_or_default();
                            self.charge(ready.len() + 1)?;
                            self.nodes[index].ready = Some(ready);
                        }
                    }
                }
                "validate" if attr(node, "nullTest") == "error" => {
                    self.nodes[index].flags |= PDF_XFA_REQUIRED;
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn parse_ui(&mut self, node: Node<'_, '_>, index: usize) {
        for child in template_children(node) {
            let name = child.tag_name().name();
            match name {
                "textEdit" | "defaultUi" => {
                    if parse_number_attr(attr(child, "multiLine"), 0) != 0 {
                        self.nodes[index].flags |= PDF_XFA_MULTILINE;
                    }
                }
                "numericEdit" => self.nodes[index].kind = PdfXfaKind::Numeric,
                "dateTimeEdit" => self.nodes[index].kind = PdfXfaKind::Date,
                "checkButton" => self.nodes[index].kind = PdfXfaKind::Check,
                "choiceList" => self.nodes[index].kind = PdfXfaKind::Choice,
                "button" => self.nodes[index].kind = PdfXfaKind::Button,
                "signature" => self.nodes[index].kind = PdfXfaKind::Signature,
                "picture" | "extras" => {}
                _ => self.nodes[index].kind = PdfXfaKind::Other,
            }
        }
    }
}

fn layout_snapshot_bytes(
    data: &[u8],
    changes: Option<&[PdfFormChange]>,
    preview: bool,
    control: Option<&Control<'_>>,
    raw_unencrypted: bool,
) -> Result<Vec<PdfXfaField>> {
    if let Some(changes) = changes
        && changes.len() > MAX_VALUES
    {
        return Err(Error::argument("Invalid XFA layout input or outputs"));
    }
    check_cancelled(control)?;
    let mut doc = if raw_unencrypted {
        EditDocument::open_unencrypted(data)?
    } else {
        EditDocument::open(data)?
    };
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let catalog = doc.catalog()?;
    let catalog_dict = catalog
        .as_dict()
        .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
        .clone();
    let Some(form_raw) = catalog_dict.get(b"AcroForm").cloned() else {
        return Ok(Vec::new());
    };
    let form_value = doc.resolve(&form_raw)?;
    if form_value.is_null() {
        return Ok(Vec::new());
    }
    let form = form_value
        .as_dict()
        .ok_or_else(|| Error::format("PDF AcroForm is not a dictionary"))?
        .clone();
    let Some(template_raw) = packet_stream(&mut doc, &form, "template", false, control)? else {
        return Ok(Vec::new());
    };
    let template_stream = doc.resolve(&template_raw)?;
    let template_bytes = doc.stream_bytes(&template_stream)?;
    if template_bytes.len() > MAX_PACKET {
        return Err(Error::limit("XFA template exceeds 8 MiB"));
    }
    let template_xml = std::str::from_utf8(&template_bytes)
        .map_err(|_| Error::unsupported("Expected UTF-8 XFA template"))?;
    if template_xml.is_empty() || template_xml.contains('\0') {
        return Err(Error::unsupported("Expected UTF-8 XFA template"));
    }
    let mut values: Vec<MetadataEntry> = Vec::new();
    let datasets_raw = packet_stream(&mut doc, &form, "datasets", false, control)?;
    if let Some(datasets_raw) = datasets_raw {
        let same_stream = EditDocument::reference_id(&datasets_raw)
            == EditDocument::reference_id(&template_raw)
            || datasets_raw.span == template_raw.span
                && datasets_raw.is_ref() == template_raw.is_ref();
        let datasets_stream = doc.resolve(&datasets_raw)?;
        let dataset_bytes = doc.stream_bytes(&datasets_stream)?;
        if dataset_bytes.len() > MAX_PACKET {
            return Err(Error::limit("XFA packet exceeds 8 MiB"));
        }
        match parse_dataset_xml(&dataset_bytes, control) {
            Ok(parsed) => {
                values = parsed
                    .leaves
                    .into_iter()
                    .map(|leaf| MetadataEntry::new(leaf.path, leaf.value))
                    .collect();
            }
            Err(error) if same_stream => {
                // A combined template-only XDP stream may omit datasets.
                let has_datasets = template_bytes
                    .windows(b"datasets".len())
                    .any(|w| w == b"datasets");
                if has_datasets {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
    let options = ParsingOptions {
        allow_dtd: false,
        // Every element can have a text or comment node on either side.
        nodes_limit: 4 * MAX_TEMPLATE_ELEMENTS as u32,
        entity_resolver: None,
    };
    let document =
        XmlDocument::parse_with_options(template_xml, options).map_err(|error| match error {
            roxmltree::Error::DtdDetected => Error::unsupported("XFA template DTD is unsupported"),
            roxmltree::Error::NodesLimitReached => Error::limit("XFA template XML limit"),
            _ => Error::format("Malformed XFA template"),
        })?;
    let root = document.root_element();
    check_template_tree(root, control)?;
    let mut template_node = None;
    if root.tag_name().namespace() == Some(XDP_NS) && root.tag_name().name() == "xdp" {
        for child in root.children().filter(Node::is_element) {
            if child.tag_name().name() == "template" && template_name(child) {
                if template_node.is_some() {
                    return Err(Error::format("Duplicate XFA template"));
                }
                template_node = Some(child);
            }
        }
    } else if root.tag_name().name() == "template" && template_name(root) {
        template_node = Some(root);
    }
    let mut state = LayoutState {
        nodes: Vec::new(),
        sheets: [Sheet {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            start: 0.0,
        }; 64],
        page_area: 0,
        has_master: false,
        visits: 0,
        measuring: false,
        master_page: 0,
        master_count: 0,
        fields: Vec::new(),
        formulas: Vec::new(),
        values,
        control,
        bytes: 0,
    };
    if let Some(template_node) = template_node {
        let mut parser = TemplateParser {
            nodes: Vec::new(),
            sheets: state.sheets,
            page_area: 0,
            content: false,
            bytes: 0,
        };
        for child in template_node.children().filter(Node::is_element) {
            if template_name(child) {
                let role = match child.tag_name().name() {
                    "subform" | "subformSet" | "exclGroup" => Some(Role::Container),
                    "field" => Some(Role::Field),
                    "draw" => Some(Role::Draw),
                    "pageSet" => Some(Role::PageSet),
                    _ => None,
                };
                if let Some(role) = role {
                    parser.add_element(child, role, 0, true)?;
                }
            }
        }
        state.nodes = parser.nodes;
        state.sheets = parser.sheets;
        state.page_area = parser.page_area;
        state.bytes = parser.bytes;
    }
    let needs_rendering = match catalog_dict.get(b"NeedsRendering") {
        Some(raw) => doc.resolve(raw)?.as_bool().unwrap_or(false),
        None => false,
    };
    state.values.sort_by(|a, b| a.key.cmp(&b.key));
    if !state.nodes.is_empty() {
        compute_indices(&mut state.nodes);
        compute_widths(&mut state.nodes);
        if state.page_area == 0 {
            state.page_area = 1;
        }
        for index in 0..state.page_area {
            if state.sheets[index].w <= 0.0 {
                state.sheets[index].w = 612.0;
            }
            if state.sheets[index].h <= 0.0 {
                state.sheets[index].h = 792.0;
            }
            if index > 0 {
                state.sheets[index].start =
                    state.sheets[index - 1].start + state.sheets[index - 1].h;
            }
        }
        let node_count = state.nodes.len();
        let first_width = state.sheets[0].w;
        let height = arrange(
            &mut state,
            0,
            node_count,
            "",
            "",
            0.0,
            0.0,
            first_width,
            None,
            0,
            LayoutMode::TopBottom,
            0,
            None,
        )?;
        if state.has_master {
            let pages = if needs_rendering {
                let page_index = locate(&mut state, height - 2e-6)?;
                page_index + 1
            } else {
                doc.pages()?.len()
            };
            if pages > MAX_VALUES {
                return Err(Error::limit("XFA master page limit"));
            }
            state.master_count = pages;
            let pageset_indices: Vec<usize> = (0..state.nodes.len())
                .filter(|&i| {
                    state.nodes[i].role == Role::PageSet
                        && state.nodes[i].master.is_some()
                        && i + 1 < state.nodes[i].end
                })
                .collect();
            for set_index in pageset_indices {
                let mut area = set_index + 1;
                let mut instance = 0usize;
                for page in 0..pages {
                    if area >= state.nodes.len() {
                        break;
                    }
                    let set_name = if state.nodes[set_index].name.is_empty() {
                        "#pageSet".to_owned()
                    } else {
                        state.nodes[set_index].name.clone()
                    };
                    let area_name = if state.nodes[area].name.is_empty() {
                        "#pageArea".to_owned()
                    } else {
                        state.nodes[area].name.clone()
                    };
                    let master = state.nodes[set_index].master.clone().unwrap_or_default();
                    let mut path = master;
                    if !state.nodes[set_index].name.is_empty() || !path.is_empty() {
                        // Component handles joining with a dot when needed.
                    }
                    if !component(&mut path, &set_name, state.nodes[set_index].index) {
                        return Err(Error::limit("XFA page-area path limit"));
                    }
                    if !component(&mut path, &area_name, state.nodes[area].index + instance) {
                        return Err(Error::limit("XFA page-area path limit"));
                    }
                    instance += 1;
                    state.master_page = page + 1;
                    let area_end = state.nodes[area].end;
                    let width = state.sheets[0].w;
                    // Avoid borrowing `path` mutably while also reading it.
                    let som = path.clone();
                    arrange(
                        &mut state,
                        area + 1,
                        area_end,
                        "",
                        &som,
                        0.0,
                        0.0,
                        width,
                        None,
                        PDF_XFA_APPROXIMATE,
                        LayoutMode::Position,
                        0,
                        None,
                    )?;
                    let set_end = state.nodes[set_index].end;
                    if state.nodes[area].end < set_end {
                        area = state.nodes[area].end;
                        instance = 0;
                    }
                }
                state.master_page = 0;
            }
        }
    }
    // Optionally align hybrid widgets when NeedsRendering is false.
    if !state.fields.is_empty() && !needs_rendering {
        align_hybrid_widgets(
            &mut doc,
            catalog_dict.get(b"AcroForm").cloned(),
            &mut state,
            control,
        )?;
    }
    // Evaluate calculations and validate edits.
    calculate_layout_fields(&mut state, changes, preview, control)?;
    Ok(state.fields)
}

fn compute_indices(nodes: &mut [Element]) {
    let mut heads: std::collections::HashMap<(usize, String), usize> =
        std::collections::HashMap::new();
    let mut root_counters = [0u32; 2];
    for index in 0..nodes.len() {
        let role = nodes[index].role;
        let name = nodes[index].name.clone();
        if role == Role::Draw && name.is_empty() {
            continue;
        }
        if matches!(role, Role::Container | Role::Field) {
            let position = if role == Role::Field {
                let value = if nodes[index].start == 0 {
                    root_counters[1]
                } else {
                    nodes[nodes[index].start - 1].children_counters[1]
                };
                if nodes[index].start == 0 {
                    root_counters[1] += 1;
                } else {
                    nodes[nodes[index].start - 1].children_counters[1] += 1;
                }
                value
            } else {
                let value = if nodes[index].start == 0 {
                    root_counters[0]
                } else {
                    nodes[nodes[index].start - 1].children_counters[0]
                };
                if nodes[index].start == 0 {
                    root_counters[0] += 1;
                } else {
                    nodes[nodes[index].start - 1].children_counters[0] += 1;
                }
                value
            };
            if name.is_empty() {
                nodes[index].index = position as usize;
                continue;
            }
        }
        let key = (nodes[index].start, name);
        if let Some(&previous) = heads.get(&key) {
            nodes[index].index = nodes[previous].index + 1;
            nodes[index].data_index = nodes[previous].data_index
                + usize::from(
                    nodes[previous].role != Role::Draw && nodes[previous].binding != BindMode::None,
                );
        }
        heads.insert(key, index);
    }
}

/// Consume the next `span` columns, so that each cell of a row continues
/// after the previous one.
fn columns_width(rest: &mut &str, mut span: u32, flags: &mut u32) -> f64 {
    let mut width = 0.0;
    while span > 0 && !rest.is_empty() {
        span -= 1;
        *rest = rest.trim_start_matches([' ', '\t']);
        let end = rest.find([' ', '\t']).unwrap_or(rest.len());
        let token = &rest[..end];
        *rest = &rest[end..];
        if token.is_empty() {
            break;
        }
        if token.len() >= 64 {
            *flags |= PDF_XFA_APPROXIMATE;
            return 0.0;
        }
        width += measure_attr(token, flags);
    }
    width
}

fn compute_widths(nodes: &mut [Element]) {
    for i in (0..nodes.len()).rev() {
        if nodes[i].role != Role::Container || nodes[i].w > 0.0 {
            continue;
        }
        if nodes[i].layout == LayoutMode::Table
            && let Some(widths) = nodes[i].widths.clone()
        {
            let mut flags = nodes[i].flags;
            nodes[i].w = columns_width(&mut widths.as_str(), MAX_VALUES as u32, &mut flags)
                + nodes[i].left
                + nodes[i].right;
            nodes[i].flags = flags;
        } else if nodes[i].layout == LayoutMode::Position {
            let mut j = i + 1;
            let end = nodes[i].end;
            while j < end {
                let child_exclude = nodes[j].exclude;
                let child_role = nodes[j].role;
                let child_w = nodes[j].w;
                let child_x = nodes[j].x;
                let next = nodes[j].end.max(j + 1);
                if !child_exclude && child_role != Role::PageSet {
                    if child_w <= 0.0 {
                        nodes[i].w = 0.0;
                        break;
                    }
                    let left = nodes[i].left;
                    let right = nodes[i].right;
                    nodes[i].w = nodes[i].w.max(child_x + child_w + left + right);
                }
                j = next;
            }
        }
    }
}

fn lookup_value<'a>(values: &'a [MetadataEntry], key: &str, group: bool) -> Option<&'a str> {
    if key.is_empty() || values.is_empty() {
        return None;
    }
    let position = values.partition_point(|item| item.key.as_str() < key);
    if position >= values.len() {
        return None;
    }
    let item = &values[position];
    if !group {
        if item.key == key {
            Some(item.value.as_str())
        } else {
            None
        }
    } else if item.key.starts_with(key) && item.key.as_bytes().get(key.len()) == Some(&b'.') {
        Some(item.key.as_str())
    } else {
        None
    }
}

/// Resolve an explicit path. Without a root it is relative to `base`.
fn reference_key(
    values: &[MetadataEntry],
    base: &str,
    reference: &str,
    index: usize,
) -> Option<String> {
    let mut key = base.to_owned();
    let rest = if let Some(rest) = reference.strip_prefix("$record.") {
        let first = values.first()?;
        let end = first.key.find(']')?;
        if end >= MAX_PATH {
            return None;
        }
        first.key[..=end].clone_into(&mut key);
        rest
    } else if let Some(rest) = reference
        .strip_prefix("$data.")
        .or_else(|| reference.strip_prefix("xfa.datasets.data."))
    {
        key.clear();
        rest
    } else if let Some(rest) = reference.strip_prefix("$.") {
        rest
    } else {
        reference
    };
    if rest.is_empty() {
        return None;
    }
    let mut rest = rest;
    while !rest.is_empty() {
        let end = rest.find(['.', '[']).unwrap_or(rest.len());
        let name = &rest[..end];
        if name.is_empty() || name.chars().any(|ch| " \\$()#@*]".contains(ch)) {
            return None;
        }
        rest = &rest[end..];
        let mut component_index = 0u32;
        if rest.starts_with('[') {
            rest = &rest[1..];
            if let Some(after) = rest.strip_prefix('*') {
                component_index = index as u32;
                rest = after;
            } else {
                let digits_end = rest
                    .find(|ch: char| !ch.is_ascii_digit())
                    .unwrap_or(rest.len());
                if digits_end == 0 {
                    return None;
                }
                component_index = rest[..digits_end].parse().ok()?;
                if component_index as usize > MAX_VALUES {
                    return None;
                }
                rest = &rest[digits_end..];
            }
            if !rest.starts_with(']') {
                return None;
            }
            rest = &rest[1..];
        }
        if !component(&mut key, name, component_index as usize) {
            return None;
        }
        if !rest.is_empty() {
            if !rest.starts_with('.') {
                return None;
            }
            rest = &rest[1..];
            if rest.is_empty() {
                return None;
            }
        }
    }
    Some(key)
}

fn component(key: &mut String, part: &str, index: usize) -> bool {
    if part.is_empty() || key.len() + part.len() * 2 + 16 > MAX_PATH {
        return false;
    }
    if !key.is_empty() {
        key.push('.');
    }
    for ch in part.chars() {
        if ch == '.' {
            key.push('\\');
        }
        key.push(ch);
    }
    key.push('[');
    key.push_str(&index.to_string());
    key.push(']');
    true
}

/// The data path of one instance, and its value when the data has it. The
/// descendants of a missing group still resolve below that group's path.
struct BoundValue {
    path: String,
    value: Option<String>,
    found: bool,
}

impl BoundValue {
    fn missing(path: String) -> Self {
        Self {
            path,
            value: None,
            found: false,
        }
    }
}

fn binding(
    state: &mut LayoutState<'_>,
    element: &Element,
    index: usize,
    base: &str,
) -> Result<BoundValue> {
    let group = element.role == Role::Container;
    let mut path = base.to_owned();
    if element.binding == BindMode::None || element.role == Role::Draw {
        return Ok(BoundValue::missing(path));
    }
    if element.binding == BindMode::Ref {
        let resolved = element
            .reference
            .as_deref()
            .and_then(|reference| reference_key(&state.values, base, reference, index));
        let Some(resolved) = resolved else {
            return Ok(BoundValue::missing(String::new()));
        };
        path = resolved;
    } else if element.name.is_empty() {
        return Ok(BoundValue::missing(path));
    } else if element.binding == BindMode::Global && !group {
        let mut key = String::new();
        if !component(&mut key, &element.name, 0) {
            return Ok(BoundValue::missing(key));
        }
        let mut matched: Option<usize> = None;
        for position in 0..state.values.len() {
            step_work(state)?;
            let item = &state.values[position];
            if item.key.len() >= key.len()
                && (item.key.len() == key.len()
                    || item.key.as_bytes()[item.key.len() - key.len() - 1] == b'.')
                && item.key.ends_with(&key)
            {
                if matched.is_some() {
                    return Ok(BoundValue::missing(key));
                }
                matched = Some(position);
            }
        }
        let item = matched
            .map(|position| &state.values[position])
            .filter(|item| item.key.len() <= MAX_PATH);
        return Ok(match item {
            Some(item) => BoundValue {
                path: item.key.clone(),
                value: Some(item.value.clone()),
                found: true,
            },
            None => BoundValue::missing(key),
        });
    } else if !component(&mut path, &element.name, index) {
        return Err(Error::limit("XFA data path limit"));
    }
    let value = lookup_value(&state.values, &path, group);
    let found = value.is_some();
    let value = value.filter(|_| !group).map(str::to_owned);
    Ok(BoundValue { path, value, found })
}

fn locate(state: &mut LayoutState<'_>, y: f64) -> Result<usize> {
    let mut index = 0usize;
    while index + 1 < state.page_area && y + 1e-6 >= state.sheets[index + 1].start {
        index += 1;
    }
    let sheet = state.sheets[index];
    let extra = ((y + 1e-6 - sheet.start).max(0.0) / sheet.h).floor();
    if !extra.is_finite() || extra > 65_535.0 {
        return Err(Error::limit("XFA page count limit"));
    }
    let page = index + extra as usize;
    Ok(page)
}

fn locate_with_start(state: &mut LayoutState<'_>, y: f64) -> Result<(usize, f64)> {
    let page = locate(state, y)?;
    let mut index = 0usize;
    while index + 1 < state.page_area && y + 1e-6 >= state.sheets[index + 1].start {
        index += 1;
    }
    let sheet = state.sheets[index];
    let extra = ((y + 1e-6 - sheet.start).max(0.0) / sheet.h).floor();
    Ok((page, sheet.start + extra * sheet.h))
}

fn page_break(state: &mut LayoutState<'_>, y: f64) -> Result<f64> {
    let (page, start) = locate_with_start(state, y)?;
    let mut index = 0usize;
    while index + 1 < state.page_area && y + 1e-6 >= state.sheets[index + 1].start {
        index += 1;
    }
    let sheet = state.sheets[index];
    let _ = page;
    Ok(if y > start + 1e-6 {
        start + sheet.h
    } else {
        start
    })
}

fn step_work(state: &mut LayoutState<'_>) -> Result<()> {
    state.visits += 1;
    if state.visits > 1_048_576 {
        return Err(Error::limit("XFA layout work limit"));
    }
    if state.visits.is_multiple_of(256) {
        check_cancelled(state.control)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::many_single_char_names)]
fn arrange(
    state: &mut LayoutState<'_>,
    begin: usize,
    end: usize,
    bind_base: &str,
    som_base: &str,
    x: f64,
    y: f64,
    width: f64,
    mut widths: Option<&str>,
    inherited: u32,
    mode: LayoutMode,
    depth: usize,
    control: Option<&Control<'_>>,
) -> Result<f64> {
    if depth >= 64 {
        return Err(Error::limit("XFA layout depth limit"));
    }
    let mut cursor = 0.0f64;
    let mut line = 0.0f64;
    let mut height = 0.0f64;
    let along = matches!(
        mode,
        LayoutMode::Row | LayoutMode::ReverseRow | LayoutMode::LeftRight | LayoutMode::RightLeft
    );
    let mut i = begin;
    while i < end {
        step_work(state)?;
        check_cancelled(control.or(state.control))?;
        let node = state.nodes[i].clone();
        if node.role == Role::PageSet {
            if state.nodes[i].master.is_none() {
                state.nodes[i].master = Some(som_base.to_owned());
            }
            if state.nodes[(i + 1)..node.end]
                .iter()
                .any(|item| item.role == Role::Field)
            {
                state.has_master = true;
            }
            i = node.end.max(i + 1);
            continue;
        }
        let mut minimum = node.minimum.max(node.initial);
        let mut maximum = node.maximum.max(minimum);
        if node.binding == BindMode::Ref
            && !node
                .reference
                .as_deref()
                .is_some_and(|reference| reference.contains("[*]"))
        {
            maximum = minimum;
        }
        if node.binding == BindMode::Global
            || node.binding == BindMode::None
            || node.name.is_empty()
        {
            maximum = minimum;
        }
        let _ = &mut minimum;
        let mut k = 0u32;
        while k < maximum {
            step_work(state)?;
            let bound = binding(state, &node, node.data_index + k as usize, bind_base)?;
            if !bound.found && k >= minimum {
                break;
            }
            let BoundValue {
                path: bound_path,
                mut value,
                ..
            } = bound;
            let part = if !node.name.is_empty() {
                node.name.clone()
            } else if node.role == Role::Field {
                "#field".to_owned()
            } else {
                "#subform".to_owned()
            };
            let mut som = som_base.to_owned();
            if node.role != Role::Draw && !component(&mut som, &part, node.index + k as usize) {
                return Err(Error::limit("XFA template path limit"));
            }
            let mut flags = inherited | node.flags;
            if state.master_page != 0
                && node.binding != BindMode::Global
                && node.binding != BindMode::Ref
            {
                value = None;
            }
            let mut w = node.w;
            let mut h = node.h;
            let mut dx = if mode == LayoutMode::Position {
                node.x
            } else {
                cursor
            };
            let mut dy = if mode == LayoutMode::Position {
                node.y
            } else {
                line
            };
            if matches!(mode, LayoutMode::Row | LayoutMode::ReverseRow)
                && let Some(widths) = &mut widths
            {
                let cell = columns_width(widths, node.span, &mut flags);
                if cell > 0.0 {
                    w = cell;
                }
            }
            if w <= 0.0 {
                w = if matches!(mode, LayoutMode::LeftRight | LayoutMode::RightLeft) {
                    width
                } else {
                    (width - dx).max(0.0)
                };
                if node.role == Role::Field {
                    flags |= PDF_XFA_APPROXIMATE;
                }
            }
            if !node.exclude
                && matches!(mode, LayoutMode::LeftRight | LayoutMode::RightLeft)
                && cursor > 0.0
                && cursor + w > width + 1e-6
            {
                cursor = 0.0;
                dx = 0.0;
                line = height;
                dy = height;
            }
            if matches!(mode, LayoutMode::RightLeft | LayoutMode::ReverseRow) {
                dx = width - dx - w;
            }
            let cols: Option<String> = if node.widths.is_some() {
                node.widths.clone()
            } else if mode == LayoutMode::Table {
                widths.map(str::to_owned)
            } else {
                None
            };
            if !state.measuring && !node.exclude && mode != LayoutMode::Position {
                let (page_index, start) = locate_with_start(state, y + dy)?;
                let page_sheet_index = {
                    let mut index = 0usize;
                    while index + 1 < state.page_area
                        && y + dy + 1e-6 >= state.sheets[index + 1].start
                    {
                        index += 1;
                    }
                    index
                };
                let page_height = state.sheets[page_sheet_index].h;
                let _ = page_index;
                let mut required = h;
                if node.role == Role::Container && node.keep && h <= 0.0 {
                    state.measuring = true;
                    let inside = arrange(
                        state,
                        i + 1,
                        node.end,
                        &bound_path,
                        &som,
                        0.0,
                        0.0,
                        (w - node.left - node.right).max(0.0),
                        cols.as_deref(),
                        flags,
                        node.layout,
                        depth + 1,
                        control,
                    )?;
                    state.measuring = false;
                    required = node.top + node.bottom + inside;
                }
                if node.before || (required > 0.0 && y + dy + required > start + page_height + 1e-6)
                {
                    line = page_break(state, y + dy)? - y;
                    dy = line;
                }
            }
            if node.role == Role::Container {
                let inside = arrange(
                    state,
                    i + 1,
                    node.end,
                    &bound_path,
                    &som,
                    x + dx + node.left,
                    y + dy + node.top,
                    (w - node.left - node.right).max(0.0),
                    cols.as_deref(),
                    flags,
                    node.layout,
                    depth + 1,
                    control,
                )?;
                if h <= 0.0 {
                    h = inside + node.top + node.bottom;
                    if mode == LayoutMode::Position
                        || node.layout == LayoutMode::Position
                        || h == 0.0
                    {
                        h = h.max(node.min_h);
                    }
                }
            } else if node.role == Role::Field {
                if !state.measuring {
                    emit_field(
                        state,
                        &node,
                        &bound_path,
                        value.as_deref(),
                        x + dx,
                        y + dy,
                        w,
                        h,
                        flags,
                        &som,
                    )?;
                }
                if h <= 0.0 {
                    h = 18.0;
                }
            }
            if node.exclude {
                k += 1;
                continue;
            }
            height = height.max(dy + h.max(0.0));
            if node.after && !state.measuring {
                height = page_break(state, y + height)? - y;
            }
            if along {
                cursor += w;
            } else if mode != LayoutMode::Position {
                line = height;
            }
            k += 1;
        }
        i = node.end.max(i + 1);
    }
    Ok(height)
}

fn page_expression(script: &str, rhs: &str) -> bool {
    let mut s = script.trim_start_matches([' ', '\r', '\n', '\t']);
    for token in ["this.rawValue", "=", rhs] {
        s = s.trim_start_matches([' ', '\r', '\n', '\t']);
        if !s.starts_with(token) {
            return false;
        }
        s = &s[token.len()..];
    }
    s = s.trim_start_matches([' ', '\r', '\n', '\t']);
    if let Some(rest) = s.strip_prefix(';') {
        s = rest;
    }
    s.trim_matches([' ', '\r', '\n', '\t']).is_empty()
}

#[allow(clippy::too_many_arguments)]
fn emit_field(
    state: &mut LayoutState<'_>,
    node: &Element,
    bound_path: &str,
    value: Option<&str>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    flags: u32,
    som: &str,
) -> Result<()> {
    if state.fields.len() >= MAX_VALUES {
        return Err(Error::limit("XFA layout field limit"));
    }
    if !y.is_finite() || y < -1_000_000.0 {
        return Err(Error::limit("XFA page limit"));
    }
    let mut flags = flags;
    let mut value_string = value
        .map(str::to_owned)
        .or_else(|| node.value.clone())
        .unwrap_or_default();
    if state.master_page != 0
        && let Some(ready) = &node.ready
        && node.language == 0
    {
        let number = if page_expression(ready, "xfa.layout.pageCount()") {
            state.master_count
        } else if page_expression(ready, "xfa.layout.page(this)") {
            state.master_page
        } else {
            0
        };
        if number != 0 {
            value_string = number.to_string();
        }
    }
    if node.language != 0
        || matches!(
            node.kind,
            PdfXfaKind::Choice | PdfXfaKind::Button | PdfXfaKind::Signature | PdfXfaKind::Other
        )
        || state.master_page != 0
    {
        flags |= PDF_XFA_READ_ONLY;
    }
    if w <= 0.0 || h <= 0.0 {
        flags |= PDF_XFA_APPROXIMATE;
    }
    let page = locate(state, y)?;
    let (bounds_x, bounds_y, page_number) = if state.master_page != 0 {
        (x, y, state.master_page - 1)
    } else {
        let mut sheet_index = 0usize;
        while sheet_index + 1 < state.page_area && y + 1e-6 >= state.sheets[sheet_index + 1].start {
            sheet_index += 1;
        }
        let sheet = state.sheets[sheet_index];
        let extra = ((y + 1e-6 - sheet.start).max(0.0) / sheet.h).floor();
        let start = sheet.start + extra * sheet.h;
        (x + sheet.x, y + sheet.y - start, page)
    };
    let on_value = if node.kind == PdfXfaKind::Check {
        Some(node.on.clone().unwrap_or_else(|| "1".to_owned()))
    } else {
        None
    };
    let off_value = if node.kind == PdfXfaKind::Check {
        Some(node.off.clone().unwrap_or_else(|| "0".to_owned()))
    } else {
        None
    };
    let path = value.map(|_| bound_path.to_owned());
    for text in [
        Some(node.name.as_str()),
        Some(som),
        path.as_deref(),
        Some(&value_string),
        node.caption.as_deref(),
        on_value.as_deref(),
        off_value.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if text.len() >= MAX_PACKET - state.bytes {
            return Err(Error::limit("XFA snapshot size limit"));
        }
        state.bytes += text.len() + 1;
    }
    state.fields.push(PdfXfaField {
        name: Some(node.name.clone()),
        path,
        value: Some(value_string),
        caption: node.caption.clone(),
        on_value,
        off_value,
        page: page_number,
        max_length: node.max_length,
        bounds: [
            bounds_x,
            bounds_y,
            if w > 0.0 { w } else { 0.0 },
            if h > 0.0 { h } else { 18.0 },
        ],
        kind: node.kind,
        calculation: PdfXfaCalculation::Plain,
        flags,
        template_path: Some(som.to_owned()),
    });
    state.formulas.push(Formula {
        script: node.script.clone(),
        language: node.language,
        state: 0,
    });
    Ok(())
}

fn align_hybrid_widgets(
    doc: &mut EditDocument<'_>,
    acroform: Option<PdfValue>,
    state: &mut LayoutState<'_>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let Some(acroform) = acroform else {
        return Ok(());
    };
    let form = doc.resolve(&acroform)?;
    let Some(form_dict) = form.as_dict() else {
        return Ok(());
    };
    let Some(fields_raw) = form_dict.get(b"Fields").cloned() else {
        return Ok(());
    };
    let fields_array = doc.resolve(&fields_raw)?;
    if fields_array.as_array().is_none_or(<[PdfValue]>::is_empty) {
        return Ok(());
    }
    let pages = doc.pages()?;
    let mut widgets: Vec<(String, usize, [f64; 4])> = Vec::new();
    let mut bytes = 0usize;
    let mut steps = 0usize;
    for (page_index, page) in pages.iter().enumerate() {
        check_cancelled(control)?;
        let (crop, rotation, user_unit) = page_geometry(doc, page, &mut steps)?;
        let annots = doc.page_annotations_raw(page)?;
        for raw in annots {
            steps += 1;
            if steps > 1_048_576 {
                return Err(Error::limit("XFA widget traversal limit"));
            }
            let resolved = doc.resolve(&raw)?;
            let Some(dict) = resolved.as_dict() else {
                continue;
            };
            if dict.get(b"Subtype").and_then(PdfValue::as_name) != Some(b"Widget".as_slice()) {
                continue;
            }
            let Some(rect_raw) = dict.get(b"Rect").cloned() else {
                continue;
            };
            let rect = doc.resolve(&rect_raw)?;
            let Some(items) = rect.as_array() else {
                continue;
            };
            if items.len() != 4 {
                continue;
            }
            let mut values = [0.0; 4];
            let mut valid = true;
            for (slot, item) in values.iter_mut().zip(items) {
                let number = doc.resolve(item)?;
                let Some(value) = number.as_number() else {
                    valid = false;
                    break;
                };
                if !value.is_finite() || value.abs() > 1e7 {
                    valid = false;
                    break;
                }
                *slot = value;
            }
            if !valid || values[0] >= values[2] || values[1] >= values[3] {
                continue;
            }
            if widgets.len() == 16_384 {
                return Err(Error::limit("XFA widget count limit"));
            }
            let mut parts = Vec::new();
            let mut current = Some(raw.clone());
            let mut depth = 0;
            while let Some(raw_parent) = current {
                if depth >= 64 {
                    return Err(Error::limit("XFA widget hierarchy limit"));
                }
                depth += 1;
                let parent = doc.resolve(&raw_parent)?;
                let Some(parent_dict) = parent.as_dict() else {
                    break;
                };
                if let Some(name_raw) = parent_dict.get(b"T").cloned() {
                    let name = doc.resolve(&name_raw)?;
                    let name = name.decode_text_string()?;
                    if !name.is_empty() {
                        parts.push(name);
                    }
                }
                current = parent_dict.get(b"Parent").cloned();
            }
            if parts.is_empty() {
                continue;
            }
            parts.reverse();
            let name = parts.join(".");
            bytes += name.len() + 1;
            if bytes > MAX_PACKET {
                return Err(Error::limit("XFA widget name limit"));
            }
            let left = values[0] - crop[0];
            let top = crop[3] - values[3];
            let right = crop[2] - values[2];
            let bottom = values[1] - crop[1];
            let width = values[2] - values[0];
            let height = values[3] - values[1];
            let box_x = match rotation {
                90 => bottom,
                180 => right,
                270 => top,
                _ => left,
            };
            let box_y = match rotation {
                90 => left,
                180 => bottom,
                270 => right,
                _ => top,
            };
            let box_w = if rotation % 180 != 0 { height } else { width };
            let box_h = if rotation % 180 != 0 { width } else { height };
            widgets.push((
                name,
                page_index,
                [
                    user_unit * box_x,
                    user_unit * box_y,
                    user_unit * box_w,
                    user_unit * box_h,
                ],
            ));
        }
    }
    // Count the fields and widgets of each path. Only a unique pair aligns.
    let mut paths: std::collections::HashMap<&str, (usize, usize, usize)> =
        std::collections::HashMap::new();
    for field in &state.fields {
        if let Some(path) = field.template_path.as_deref() {
            paths.entry(path).or_default().0 += 1;
        }
    }
    for (index, (name, _, _)) in widgets.iter().enumerate() {
        if let Some(entry) = paths.get_mut(name.as_str()) {
            entry.1 += 1;
            entry.2 = index;
        }
    }
    let pairs: Vec<Option<usize>> = state
        .fields
        .iter()
        .map(|field| match paths.get(field.template_path.as_deref()?) {
            Some(&(1, 1, widget)) => Some(widget),
            _ => None,
        })
        .collect();
    for (field, widget) in state.fields.iter_mut().zip(pairs) {
        let Some(widget) = widget else {
            continue;
        };
        let (_, page, bounds) = &widgets[widget];
        field.page = *page;
        field.bounds = *bounds;
        field.flags = (field.flags & !PDF_XFA_APPROXIMATE) | PDF_XFA_WIDGET;
    }
    Ok(())
}

fn page_inherited_value(
    doc: &mut EditDocument<'_>,
    page: &crate::edit::PageRef,
    key: &[u8],
    steps: &mut usize,
) -> Result<Option<PdfValue>> {
    let mut dict = page.dict.clone();
    for _ in 0..64 {
        *steps += 1;
        if *steps > 1_048_576 {
            return Err(Error::limit("XFA widget traversal limit"));
        }
        if let Some(value) = dict.get(key).cloned() {
            return Ok(Some(value));
        }
        let Some(parent) = dict.get(b"Parent").cloned() else {
            break;
        };
        let parent_value = doc.resolve(&parent)?;
        let Some(parent_dict) = parent_value.as_dict() else {
            break;
        };
        dict = parent_dict.clone();
    }
    Ok(None)
}

fn page_box(
    doc: &mut EditDocument<'_>,
    page: &crate::edit::PageRef,
    key: &[u8],
    steps: &mut usize,
) -> Result<Option<[f64; 4]>> {
    let Some(raw) = page_inherited_value(doc, page, key, steps)? else {
        return Ok(None);
    };
    let value = doc.resolve(&raw)?;
    let Some(items) = value.as_array() else {
        return Ok(None);
    };
    if items.len() != 4 {
        return Ok(None);
    }
    let mut out = [0.0; 4];
    for (slot, item) in out.iter_mut().zip(items) {
        let number = doc.resolve(item)?;
        let Some(value) = number.as_number() else {
            return Ok(None);
        };
        if !value.is_finite() || value.abs() > Limits::MAX_COORD {
            return Ok(None);
        }
        *slot = value;
    }
    if out[0] >= out[2] || out[1] >= out[3] {
        return Ok(None);
    }
    Ok(Some(out))
}

fn page_geometry(
    doc: &mut EditDocument<'_>,
    page: &crate::edit::PageRef,
    steps: &mut usize,
) -> Result<([f64; 4], u32, f64)> {
    let media = page_box(doc, page, b"MediaBox", steps)?.unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let crop = page_box(doc, page, b"CropBox", steps)?.unwrap_or(media);
    let crop = [
        crop[0].max(media[0]),
        crop[1].max(media[1]),
        crop[2].min(media[2]),
        crop[3].min(media[3]),
    ];
    if crop[0] >= crop[2] || crop[1] >= crop[3] {
        return Err(Error::format("PDF page crop has no MediaBox intersection"));
    }
    let rotation = match page_inherited_value(doc, page, b"Rotate", steps)? {
        Some(raw) => {
            let value = doc.resolve(&raw)?;
            let number = value.as_number().unwrap_or(0.0);
            if !number.is_finite() || number.abs() > Limits::MAX_COORD {
                return Err(Error::format("Invalid PDF page rotation"));
            }
            let normalized = number.rem_euclid(360.0);
            if normalized % 90.0 != 0.0 {
                return Err(Error::format("Invalid PDF page rotation"));
            }
            normalized as u32
        }
        None => 0,
    };
    let user_unit = match page_inherited_value(doc, page, b"UserUnit", steps)? {
        Some(raw) => {
            let value = doc.resolve(&raw)?;
            let number = value.as_number().unwrap_or(1.0);
            if !number.is_finite() || number <= 0.0 || number > Limits::MAX_COORD {
                return Err(Error::format("Invalid PDF UserUnit"));
            }
            number
        }
        None => 1.0,
    };
    Ok((crop, rotation, user_unit))
}

#[derive(Debug, Clone, Copy)]
struct Aggregate {
    count: usize,
    sum: f64,
    correction: f64,
    low: f64,
    high: f64,
}

impl Aggregate {
    fn new() -> Self {
        Self {
            count: 0,
            sum: 0.0,
            correction: 0.0,
            low: 0.0,
            high: 0.0,
        }
    }

    fn add(&mut self, value: f64) {
        if self.count == 0 || value < self.low {
            self.low = value;
        }
        if self.count == 0 || value > self.high {
            self.high = value;
        }
        self.count += 1;
        let sum = self.sum + value;
        self.correction += if self.sum.abs() >= value.abs() {
            (self.sum - sum) + value
        } else {
            (value - sum) + self.sum
        };
        self.sum = sum;
    }
}

struct CalcModel<'a, 'c> {
    fields: &'a mut [PdfXfaField],
    formulas: &'a mut [Formula],
    values: &'a [MetadataEntry],
    control: Option<&'c Control<'c>>,
    steps: usize,
    bytes: usize,
}

impl CalcModel<'_, '_> {
    fn step(&mut self) -> Result<()> {
        self.steps += 1;
        if self.steps > 2_097_152 {
            return Err(Error::limit("XFA calculation work limit"));
        }
        if self.steps.is_multiple_of(256) {
            check_cancelled(self.control)?;
        }
        Ok(())
    }

    fn assign(&mut self, index: usize, value: &str) -> Result<bool> {
        if value.len() > MAX_PACKET.saturating_sub(self.bytes) {
            return Err(Error::limit("XFA calculation output limit"));
        }
        self.bytes += value.len();
        self.fields[index].value = Some(value.to_owned());
        Ok(true)
    }
}

fn valid_xfa_input(field: &PdfXfaField, text: &str) -> bool {
    if field.flags & PDF_XFA_READ_ONLY != 0 {
        return false;
    }
    if text.is_empty() && field.flags & PDF_XFA_REQUIRED != 0 {
        return false;
    }
    if field.kind == PdfXfaKind::Check {
        let on = field.on_value.as_deref().unwrap_or("1");
        let off = field.off_value.as_deref().unwrap_or("0");
        if text != on && text != off {
            return false;
        }
    }
    if field.kind == PdfXfaKind::Numeric && crate::form_calc::parse_form_number(text).is_none() {
        return false;
    }
    if field.max_length > 0 && text.chars().count() > field.max_length {
        return false;
    }
    true
}

fn calculate_layout_fields(
    state: &mut LayoutState<'_>,
    changes: Option<&[PdfFormChange]>,
    preview: bool,
    control: Option<&Control<'_>>,
) -> Result<()> {
    check_cancelled(control)?;
    let edits = changes.unwrap_or(&[]);
    {
        let mut model = CalcModel {
            fields: &mut state.fields,
            formulas: &mut state.formulas,
            values: &state.values,
            control,
            steps: 0,
            bytes: 0,
        };
        for (j, change) in edits.iter().enumerate() {
            if change.name.is_empty() || change.name.len() > MAX_PATH || change.values.len() != 1 {
                return Err(Error::argument("Expected one value per XFA path"));
            }
            validate_xml_text(&change.values[0])?;
            if edits[..j].iter().any(|prior| prior.name == change.name) {
                return Err(Error::argument("Duplicate XFA layout edit"));
            }
            let mut found = false;
            let field_count = model.fields.len();
            for i in 0..field_count {
                model.step()?;
                let key = if preview {
                    model.fields[i].template_path.as_deref()
                } else {
                    model.fields[i].path.as_deref()
                };
                if key != Some(change.name.as_str()) {
                    continue;
                }
                if preview && found {
                    return Err(Error::argument("Ambiguous XFA template path"));
                }
                if !valid_xfa_input(&model.fields[i], &change.values[0]) {
                    return Err(Error::argument("Invalid or read-only XFA field"));
                }
                let value = change.values[0].clone();
                model.assign(i, &value)?;
                found = true;
            }
            if !found {
                return Err(Error::argument("Unknown XFA layout path"));
            }
        }
        let count = model.fields.len();
        let mut all_ok = true;
        for i in 0..count {
            model.step()?;
            let ok = evaluate_xfa_field(&mut model, i, 0)?;
            if !ok {
                all_ok = false;
            }
        }
        if !edits.is_empty() && !preview {
            for i in 0..count {
                let calculated = model.formulas[i].language != 0;
                let computed = model.fields[i].calculation == PdfXfaCalculation::Computed;
                let has_path = model.fields[i].path.is_some();
                if calculated && (!computed || !has_path) {
                    return Err(Error::unsupported(
                        "Unresolved or unsupported XFA calculation",
                    ));
                }
            }
            if !all_ok {
                for i in 0..count {
                    if model.formulas[i].language != 0
                        && model.fields[i].calculation != PdfXfaCalculation::Computed
                    {
                        return Err(Error::unsupported(
                            "Unresolved or unsupported XFA calculation",
                        ));
                    }
                }
            }
        }
    }
    check_cancelled(control)?;
    Ok(())
}

fn evaluate_xfa_field(model: &mut CalcModel<'_, '_>, index: usize, depth: usize) -> Result<bool> {
    if model.formulas[index].language == 0 {
        return Ok(true);
    }
    if model.formulas[index].state == 2 {
        return Ok(model.fields[index].calculation == PdfXfaCalculation::Computed);
    }
    if model.formulas[index].state != 0 || depth >= 40 {
        return Ok(false);
    }
    model.formulas[index].state = 1;
    let script = model.formulas[index].script.clone();
    let language = model.formulas[index].language;
    let javascript = language == 2;
    let finish = |model: &mut CalcModel<'_, '_>,
                  status: Option<PdfXfaCalculation>,
                  value: Option<String>|
     -> Result<bool> {
        model.formulas[index].state = 2;
        if let Some(status) = status {
            model.fields[index].calculation = status;
            return Ok(false);
        }
        if let Some(value) = value {
            model.assign(index, &value)?;
        }
        model.fields[index].calculation = PdfXfaCalculation::Computed;
        Ok(true)
    };
    let Some(script) = script else {
        return finish(model, Some(PdfXfaCalculation::Unsupported), None);
    };
    if language > 2 {
        return finish(model, Some(PdfXfaCalculation::Unsupported), None);
    }
    let trimmed = script.trim_start_matches([' ', '\t', '\r', '\n']);
    if javascript && trimmed.starts_with("var") {
        match select_js_data(model, index, &script, depth)? {
            SelectOutcome::Done => return finish(model, None, None),
            SelectOutcome::Failed(state) => return finish(model, Some(state), None),
            SelectOutcome::NotSelection => {
                return finish(model, Some(PdfXfaCalculation::Unsupported), None);
            }
        }
    }
    let mut parser = XfaExprParser {
        model,
        field_index: index,
        text: script,
        cursor: 0,
        failure: None,
        javascript,
        depth,
    };
    parser.skip();
    if parser.javascript
        && parser.text[parser.cursor..].starts_with("this.parent.instanceManager.count")
    {
        parser.cursor += "this.parent.instanceManager.count".len();
        if !parser.take_char(';') {
            parser.fail(PdfXfaCalculation::Unsupported);
        }
        parser.skip();
    }
    if parser.javascript && parser.text[parser.cursor..].starts_with("this.rawValue") {
        parser.cursor += "this.rawValue".len();
        if !parser.take_char('=') {
            parser.fail(PdfXfaCalculation::Unsupported);
        }
    }
    let value = parser.expression()?;
    parser.take_char(';');
    parser.skip();
    if parser.cursor != parser.text.len() {
        parser.fail(PdfXfaCalculation::Unsupported);
    }
    let failure = parser.failure;
    drop(parser);
    if let Some(state) = failure {
        return finish(model, Some(state), None);
    }
    let formatted = crate::form_calc::format_form_number(value);
    if model.fields[index].max_length > 0
        && formatted.chars().count() > model.fields[index].max_length
    {
        return finish(model, Some(PdfXfaCalculation::Invalid), None);
    }
    finish(model, None, Some(formatted))
}

enum SelectOutcome {
    NotSelection,
    Done,
    Failed(PdfXfaCalculation),
}

fn select_js_data(
    model: &mut CalcModel<'_, '_>,
    index: usize,
    script: &str,
    depth: usize,
) -> Result<SelectOutcome> {
    let mut parser = JsSelectParser {
        text: script,
        cursor: 0,
        failed: false,
    };
    let mut keys: Option<(String, String)> = None;
    let mut blocks = 0usize;
    loop {
        parser.skip();
        if parser.at_end() {
            break;
        }
        blocks += 1;
        if blocks > 16 {
            return Ok(SelectOutcome::NotSelection);
        }
        let Some((a, key1)) = parser.named_node() else {
            return Ok(SelectOutcome::NotSelection);
        };
        let Some((b, key2)) = parser.named_node() else {
            return Ok(SelectOutcome::NotSelection);
        };
        let Some(dest) = parser.declaration() else {
            return Ok(SelectOutcome::NotSelection);
        };
        if a == b || a == dest || b == dest || !parser.take_char(';') {
            return Ok(SelectOutcome::NotSelection);
        }
        parser.skip();
        if !parser.literal_word("if")
            || !parser.take_char('(')
            || !parser.literal_raw(&a)
            || !parser.literal_raw("!=")
            || !parser.literal_raw("null")
            || !parser.take_char(')')
        {
            return Ok(SelectOutcome::NotSelection);
        }
        if !parser.branch(&dest, &a) || !parser.literal_word("else") || !parser.branch(&dest, &b) {
            return Ok(SelectOutcome::NotSelection);
        }
        if let Some((first, second)) = &keys {
            if first != &key1 || second != &key2 {
                return Ok(SelectOutcome::NotSelection);
            }
        } else {
            keys = Some((key1.clone(), key2.clone()));
        }
    }
    if parser.failed || keys.is_none() {
        return Ok(SelectOutcome::NotSelection);
    }
    let keys = keys.unwrap();
    let Some(path) = model.fields[index].path.clone() else {
        return Ok(SelectOutcome::Failed(PdfXfaCalculation::Unresolved));
    };
    let Some(dot) = path.rfind('.') else {
        return Ok(SelectOutcome::Failed(PdfXfaCalculation::Unresolved));
    };
    let prefix = &path[..=dot];
    for key in [&keys.0, &keys.1] {
        let target_key = format!("{prefix}{key}[0]");
        let value = model
            .values
            .binary_search_by(|entry| entry.key.cmp(&target_key))
            .ok()
            .map(|position| model.values[position].value.clone());
        let Some(mut value) = value else {
            continue;
        };
        let count = model.fields.len();
        let matching =
            (0..count).find(|&i| model.fields[i].path.as_deref() == Some(target_key.as_str()));
        if let Some(field_index) = matching {
            model.step()?;
            if !evaluate_xfa_field(model, field_index, depth + 1)? {
                return Ok(SelectOutcome::Failed(PdfXfaCalculation::Unresolved));
            }
            value = model.fields[field_index].value.clone().unwrap_or_default();
        }
        model.assign(index, &value)?;
        return Ok(SelectOutcome::Done);
    }
    Ok(SelectOutcome::Failed(PdfXfaCalculation::Unresolved))
}

struct JsSelectParser<'a> {
    text: &'a str,
    cursor: usize,
    failed: bool,
}

impl JsSelectParser<'_> {
    fn skip(&mut self) {
        loop {
            while self.cursor < self.text.len()
                && self.text.as_bytes()[self.cursor].is_ascii_whitespace()
            {
                self.cursor += 1;
            }
            if self.text[self.cursor..].starts_with("//") {
                while self.cursor < self.text.len()
                    && !matches!(self.text.as_bytes()[self.cursor], b'\r' | b'\n')
                {
                    self.cursor += 1;
                }
            } else {
                break;
            }
        }
    }

    fn at_end(&self) -> bool {
        self.cursor >= self.text.len()
    }

    fn take_char(&mut self, ch: char) -> bool {
        self.skip();
        if self.text[self.cursor..].starts_with(ch) {
            self.cursor += ch.len_utf8();
            true
        } else {
            false
        }
    }

    fn literal_raw(&mut self, word: &str) -> bool {
        self.skip();
        if self.text[self.cursor..].starts_with(word) {
            self.cursor += word.len();
            true
        } else {
            false
        }
    }

    fn literal_word(&mut self, word: &str) -> bool {
        self.skip();
        if self.text[self.cursor..].starts_with(word) {
            let end = self.cursor + word.len();
            if end == self.text.len()
                || !self
                    .text
                    .as_bytes()
                    .get(end)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            {
                self.cursor = end;
                return true;
            }
        }
        false
    }

    fn identifier(&mut self) -> Option<String> {
        self.skip();
        let bytes = self.text.as_bytes();
        let start = self.cursor;
        if start >= bytes.len() || !(bytes[start].is_ascii_alphabetic() || bytes[start] == b'_') {
            return None;
        }
        let mut end = start + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        self.cursor = end;
        Some(self.text[start..end].to_owned())
    }

    fn declaration(&mut self) -> Option<String> {
        let saved = self.cursor;
        if !self.literal_raw("var") {
            return None;
        }
        if self.cursor < self.text.len() && !self.text.as_bytes()[self.cursor].is_ascii_whitespace()
        {
            self.cursor = saved;
            return None;
        }
        let name = self.identifier()?;
        if name.len() >= 128 {
            return None;
        }
        Some(name)
    }

    fn named_node(&mut self) -> Option<(String, String)> {
        let alias = self.declaration()?;
        if !self.take_char('=')
            || !self.literal_raw("this.parent.dataNode.nodes.namedItem")
            || !self.take_char('(')
        {
            return None;
        }
        self.skip();
        let quote = self.text.as_bytes().get(self.cursor).copied()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        self.cursor += 1;
        let inner = self.text.as_bytes().get(self.cursor)?;
        if !inner.is_ascii_alphabetic() && *inner != b'_' {
            return None;
        }
        let node = self.identifier()?;
        if node.len() >= 128 || self.text.as_bytes().get(self.cursor).copied() != Some(quote) {
            return None;
        }
        self.cursor += 1;
        if !self.take_char(')') || !self.take_char(';') {
            return None;
        }
        Some((alias, node))
    }

    fn branch(&mut self, output: &str, source: &str) -> bool {
        self.take_char('{')
            && self.literal_raw(output)
            && self.take_char('=')
            && self.literal_raw(source)
            && self.literal_raw(".value")
            && self.take_char(';')
            && self.take_char('}')
    }
}

struct XfaExprParser<'m, 'a, 'c> {
    model: &'m mut CalcModel<'a, 'c>,
    field_index: usize,
    text: String,
    cursor: usize,
    failure: Option<PdfXfaCalculation>,
    javascript: bool,
    depth: usize,
}

impl XfaExprParser<'_, '_, '_> {
    fn skip(&mut self) {
        loop {
            while self.cursor < self.text.len()
                && self.text.as_bytes()[self.cursor].is_ascii_whitespace()
            {
                self.cursor += 1;
            }
            if self.javascript && self.text[self.cursor..].starts_with("//") {
                while self.cursor < self.text.len()
                    && !matches!(self.text.as_bytes()[self.cursor], b'\r' | b'\n')
                {
                    self.cursor += 1;
                }
            } else {
                break;
            }
        }
    }

    fn fail(&mut self, state: PdfXfaCalculation) {
        if self.failure.is_none() {
            self.failure = Some(state);
        }
    }

    fn step(&mut self) -> Result<bool> {
        if self.failure.is_some() || self.depth >= 40 {
            return Ok(false);
        }
        self.model.step()?;
        Ok(self.failure.is_none())
    }

    fn take_char(&mut self, ch: char) -> bool {
        self.skip();
        if self.text[self.cursor..].starts_with(ch) {
            self.cursor += ch.len_utf8();
            true
        } else {
            false
        }
    }

    fn bounded(&mut self, value: f64) -> f64 {
        if value.is_finite() && value.abs() <= 1e12 {
            value
        } else {
            self.fail(PdfXfaCalculation::Invalid);
            0.0
        }
    }

    fn expression(&mut self) -> Result<f64> {
        let mut value = self.product()?;
        loop {
            self.skip();
            let Some(op) = self.text.as_bytes().get(self.cursor).copied() else {
                return Ok(value);
            };
            if self.failure.is_some() || (op != b'+' && op != b'-') {
                return Ok(value);
            }
            self.cursor += 1;
            let rhs = self.product()?;
            value = self.bounded(if op == b'+' { value + rhs } else { value - rhs });
        }
    }

    fn product(&mut self) -> Result<f64> {
        let mut value = self.atom()?;
        loop {
            self.skip();
            let Some(op) = self.text.as_bytes().get(self.cursor).copied() else {
                return Ok(value);
            };
            if self.failure.is_some() || (op != b'*' && op != b'/') {
                return Ok(value);
            }
            self.cursor += 1;
            let rhs = self.atom()?;
            if op == b'/' && rhs == 0.0 {
                self.fail(PdfXfaCalculation::Invalid);
                return Ok(0.0);
            }
            value = self.bounded(if op == b'*' { value * rhs } else { value / rhs });
        }
    }

    fn atom(&mut self) -> Result<f64> {
        if !self.step()? {
            self.fail(PdfXfaCalculation::Unsupported);
            return Ok(0.0);
        }
        self.skip();
        let negative = self.take_char('-');
        let sign = if negative {
            -1.0
        } else {
            self.take_char('+');
            1.0
        };
        if self.take_char('(') {
            self.depth += 1;
            let value = self.expression()?;
            self.depth -= 1;
            if !self.take_char(')') {
                self.fail(PdfXfaCalculation::Unsupported);
            }
            return Ok(sign * value);
        }
        let bytes = self.text.as_bytes();
        let start = self.cursor;
        let named = |byte: u8| byte.is_ascii_alphabetic() || byte == b'_';
        if start < bytes.len() && (named(bytes[start]) || bytes[start] == b'$') {
            let mut end = start;
            while end < bytes.len() && named(bytes[end]) {
                end += 1;
            }
            let name = self.text[start..end].to_owned();
            self.cursor = end;
            if self.take_char('(') {
                self.depth += 1;
                let value = self.call(&name)?;
                self.depth -= 1;
                return Ok(sign * value);
            }
            self.cursor = start;
            let value = self.operand(None)?;
            return Ok(sign * value);
        }
        if start >= bytes.len() || (!bytes[start].is_ascii_digit() && bytes[start] != b'.') {
            self.fail(PdfXfaCalculation::Unsupported);
            return Ok(0.0);
        }
        let value = self.decimal()?;
        Ok(sign * value)
    }

    fn decimal(&mut self) -> Result<f64> {
        self.skip();
        let bytes = self.text.as_bytes();
        let start = self.cursor;
        let mut cursor = start;
        let mut digits = 0usize;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
            digits += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'.' {
            cursor += 1;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
                digits += 1;
            }
        }
        if digits == 0 || digits > 32 || matches!(bytes.get(cursor), Some(b'e' | b'E')) {
            self.fail(PdfXfaCalculation::Invalid);
            return Ok(0.0);
        }
        let value = self.text[start..cursor]
            .parse::<f64>()
            .map_err(|_| Error::format("Invalid XFA number"))?;
        if !value.is_finite() || value.abs() > 1e12 {
            self.fail(PdfXfaCalculation::Invalid);
            return Ok(0.0);
        }
        self.cursor = cursor;
        Ok(value)
    }

    fn call(&mut self, name: &str) -> Result<f64> {
        if self.javascript {
            self.fail(PdfXfaCalculation::Unsupported);
            return Ok(0.0);
        }
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "sum" | "avg" | "min" | "max" | "count") {
            let mut aggregate = Aggregate::new();
            loop {
                self.skip();
                let candidate = self.cursor;
                if candidate < self.text.len() {
                    let byte = self.text.as_bytes()[candidate];
                    if byte.is_ascii_alphabetic() || matches!(byte, b'$' | b'_') {
                        let end = self.text[candidate..]
                            .find(['(', ')', ',', ' ', '\t', '\r', '\n'])
                            .map_or(self.text.len(), |offset| candidate + offset);
                        let token = &self.text[candidate..end];
                        if token.contains('[') && token.contains('*') {
                            let mut value_holder = 0.0;
                            self.operand(Some((&mut aggregate, &mut value_holder)))?;
                            if !self.take_char(',') {
                                break;
                            }
                            continue;
                        }
                    }
                }
                let value = self.expression()?;
                aggregate.add(value);
                self.model.step()?;
                if self.failure.is_some() || !self.take_char(',') {
                    break;
                }
            }
            if aggregate.count == 0 || !self.take_char(')') {
                self.fail(PdfXfaCalculation::Unsupported);
            }
            if aggregate.count == 0 {
                return Ok(0.0);
            }
            return match lower.as_str() {
                "count" => Ok(aggregate.count as f64),
                "min" => Ok(aggregate.low),
                "max" => Ok(aggregate.high),
                "avg" => {
                    Ok(self
                        .bounded((aggregate.sum + aggregate.correction) / aggregate.count as f64))
                }
                _ => Ok(self.bounded(aggregate.sum + aggregate.correction)),
            };
        }
        if lower == "abs" || lower == "round" {
            let value = self.expression()?;
            let absolute = lower == "abs";
            let places = if !absolute && self.take_char(',') {
                self.expression()?
            } else {
                0.0
            };
            if !self.take_char(')') {
                self.fail(PdfXfaCalculation::Unsupported);
            }
            if absolute {
                return Ok(value.abs());
            }
            if !(0.0..=6.0).contains(&places) || places.fract() > 0.0 {
                self.fail(PdfXfaCalculation::Invalid);
                return Ok(0.0);
            }
            let mut factor = 1.0;
            for _ in 0..places as u32 {
                factor *= 10.0;
            }
            return Ok((value * factor).round() / factor);
        }
        self.fail(PdfXfaCalculation::Unsupported);
        Ok(0.0)
    }

    fn operand(&mut self, mut aggregate: Option<(&mut Aggregate, &mut f64)>) -> Result<f64> {
        self.step()?;
        self.skip();
        let operand_start = self.cursor;
        let source_owned;
        let source: &str;
        let data;
        let text = self.text.clone();
        let bytes = text.as_bytes();
        let mut s = self.cursor;
        let mut at;
        if text[s..].starts_with("$record.") {
            data = true;
            let Some(field) = self.model.fields.get(self.field_index) else {
                self.fail(PdfXfaCalculation::Unresolved);
                return Ok(0.0);
            };
            let Some(path) = field.path.clone() else {
                self.fail(PdfXfaCalculation::Unresolved);
                return Ok(0.0);
            };
            source_owned = path;
            source = &source_owned;
            let Some(end) = source.find(']') else {
                self.fail(PdfXfaCalculation::Unresolved);
                return Ok(0.0);
            };
            if source.as_bytes().get(end + 1) != Some(&b'.') {
                self.fail(PdfXfaCalculation::Unresolved);
                return Ok(0.0);
            }
            at = end + 2;
            s += 8;
        } else if text[s..].starts_with("$data.") {
            data = true;
            let Some(field) = self.model.fields.get(self.field_index) else {
                self.fail(PdfXfaCalculation::Unresolved);
                return Ok(0.0);
            };
            let Some(path) = field.path.clone() else {
                self.fail(PdfXfaCalculation::Unresolved);
                return Ok(0.0);
            };
            source_owned = path;
            source = &source_owned;
            at = 0;
            s += 6;
        } else {
            data = false;
            let Some(field) = self.model.fields.get(self.field_index) else {
                self.fail(PdfXfaCalculation::Unresolved);
                return Ok(0.0);
            };
            let source_value = field.template_path.clone();
            let Some(path) = source_value else {
                self.fail(PdfXfaCalculation::Unresolved);
                return Ok(0.0);
            };
            source_owned = path;
            source = &source_owned;
            let dot = source.rfind('.').map_or(0, |position| position + 1);
            at = dot;
            if text[s..].starts_with("this.parent.") && self.javascript {
                s += 12;
                let mut offset = at;
                while text[s..].starts_with("parent.") {
                    if offset == 0 {
                        self.fail(PdfXfaCalculation::Unresolved);
                        return Ok(0.0);
                    }
                    offset -= 1;
                    while offset > 0 && source.as_bytes()[offset - 1] != b'.' {
                        offset -= 1;
                    }
                    s += 7;
                }
                at = offset;
                if text[s..].starts_with("index") {
                    let after = text.as_bytes().get(s + 5).copied().unwrap_or(0);
                    if !(after.is_ascii_alphabetic() || after.is_ascii_digit() || after == b'_') {
                        if at < 4 || source.as_bytes()[at - 2] != b']' {
                            self.fail(PdfXfaCalculation::Unresolved);
                            return Ok(0.0);
                        }
                        let bytes_src = source.as_bytes();
                        let mut number_start = at - 2;
                        while number_start > 0 && bytes_src[number_start - 1].is_ascii_digit() {
                            number_start -= 1;
                        }
                        let number: f64 = source[number_start..at - 2].parse().unwrap_or(0.0);
                        self.cursor = s + 5;
                        return Ok(number);
                    }
                }
            } else if text[s..].starts_with("$.") && !self.javascript {
                s += 2;
            }
        }
        let relative = !data && s == operand_start;
        let mut prefix = at;
        let mut key = source[..at].to_owned();
        let mut wild: Option<usize> = None;
        loop {
            if s >= bytes.len() || !(bytes[s].is_ascii_alphabetic() || bytes[s] == b'_') {
                self.fail(PdfXfaCalculation::Unsupported);
                return Ok(0.0);
            }
            let name_start = s;
            s += 1;
            while s < bytes.len()
                && (bytes[s].is_ascii_alphabetic() || bytes[s].is_ascii_digit() || bytes[s] == b'_')
            {
                s += 1;
            }
            if key.len() + (s - name_start) + 16 > MAX_PATH {
                self.fail(PdfXfaCalculation::Unsupported);
                return Ok(0.0);
            }
            key.push_str(&text[name_start..s]);
            key.push('[');
            if s < bytes.len() && bytes[s] == b'[' {
                s += 1;
                if s < bytes.len()
                    && bytes[s] == b'*'
                    && wild.is_none()
                    && aggregate.is_some()
                    && !self.javascript
                {
                    wild = Some(key.len());
                    key.push('*');
                    s += 1;
                } else {
                    let digits_start = s;
                    while s < bytes.len() && bytes[s].is_ascii_digit() {
                        s += 1;
                    }
                    if s == digits_start || s - digits_start > 8 || self.javascript {
                        self.fail(PdfXfaCalculation::Unsupported);
                        return Ok(0.0);
                    }
                    key.push_str(&text[digits_start..s]);
                }
                if s >= bytes.len() || bytes[s] != b']' {
                    self.fail(PdfXfaCalculation::Unsupported);
                    return Ok(0.0);
                }
                s += 1;
            } else {
                key.push('0');
            }
            key.push(']');
            if text[s..].starts_with(".rawValue") {
                s += 9;
                break;
            }
            if s >= bytes.len() || bytes[s] != b'.' {
                if self.javascript {
                    self.fail(PdfXfaCalculation::Unsupported);
                    return Ok(0.0);
                }
                break;
            }
            key.push('.');
            s += 1;
        }
        self.cursor = s;
        if wild.is_some() {
            self.skip();
            let next = text.as_bytes().get(self.cursor).copied();
            if !matches!(next, Some(b',' | b')')) {
                self.fail(PdfXfaCalculation::Unsupported);
                return Ok(0.0);
            }
        }
        let mut value = 0.0;
        let mut count = 0usize;
        loop {
            for i in 0..self.model.fields.len() {
                self.model.step()?;
                let field = &self.model.fields[i];
                let path = if data {
                    &field.path
                } else {
                    &field.template_path
                };
                if !matches_path(path.as_deref(), &key, wild) {
                    continue;
                }
                let kind = field.kind;
                count += 1;
                if count > 1 && wild.is_none() {
                    self.fail(PdfXfaCalculation::Unresolved);
                    return Ok(0.0);
                }
                if self.javascript && kind != PdfXfaKind::Numeric {
                    self.fail(PdfXfaCalculation::Unsupported);
                    return Ok(0.0);
                }
                if !evaluate_xfa_field(self.model, i, self.depth + 1)? {
                    self.fail(PdfXfaCalculation::Unresolved);
                    return Ok(0.0);
                }
                let text_value = self.model.fields[i].value.as_deref().unwrap_or_default();
                let Some(number) = crate::form_calc::parse_form_number(text_value) else {
                    self.fail(PdfXfaCalculation::Invalid);
                    return Ok(0.0);
                };
                value = number;
                if let Some((aggregate, _)) = aggregate.as_mut() {
                    aggregate.add(number);
                }
            }
            if count > 0 {
                break;
            }
            // A relative name can refer to any enclosing scope, nearest first.
            // An explicit data path or this.parent never changes scope.
            if relative && prefix > 0 {
                let mut parent = prefix - 1;
                while parent > 0 && key.as_bytes()[parent - 1] != b'.' {
                    parent -= 1;
                }
                if let Some(position) = wild.as_mut() {
                    *position -= prefix - parent;
                }
                key.replace_range(parent..prefix, "");
                prefix = parent;
                continue;
            }
            self.fail(PdfXfaCalculation::Unresolved);
            return Ok(0.0);
        }
        Ok(value)
    }
}

fn matches_path(path: Option<&str>, key: &str, wild: Option<usize>) -> bool {
    let Some(path) = path else {
        return false;
    };
    let Some(wild) = wild else {
        return path == key;
    };
    let prefix = &key[..wild];
    if !path.starts_with(prefix) {
        return false;
    }
    let rest = &path[wild..];
    let bytes = rest.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return false;
    }
    let mut end = 1;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    rest[end..] == key[wild + 1..]
}
