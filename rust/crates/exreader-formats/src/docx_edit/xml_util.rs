// SPDX-License-Identifier: MIT

//! Byte-span-preserving OOXML parser and writer helpers mirroring
//! `src/docx_edit_io.c` and `src/docx_edit_internal.h`.

use exreader_core::document::{DocNode, Document};
use exreader_core::error::{Error, Limits, Result};
use exreader_core::text::{canonical_path, resolve_path};
use roxmltree::{Document as XmlDoc, Node as XmlNode, ParsingOptions};

use crate::xml::{expanded_name, parse_xml_memory_tree, reject_xml_entities};

pub(crate) const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(crate) const WS: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
pub(crate) const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(crate) const RS: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";
pub(crate) const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(crate) const CT_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
pub(crate) const WP: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
pub(crate) const WPS: &str = "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing";
pub(crate) const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub(crate) const AS: &str = "http://purl.oclc.org/ooxml/drawingml/main";
pub(crate) const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
pub(crate) const PICS: &str = "http://purl.oclc.org/ooxml/drawingml/picture";
pub(crate) const VML: &str = "urn:schemas-microsoft-com:vml";

use super::footnote::write_footnote_reference;
use super::{
    EDIT_ALIGN, EDIT_BOLD, EDIT_COLOR, EDIT_FONT, EDIT_INDENT, EDIT_ITALIC, EDIT_KEEP_LINES,
    EDIT_KEEP_NEXT, EDIT_NUMBERING, EDIT_PAGE_BEFORE, EDIT_SIZE, EDIT_SPACING, EditAlignment,
    EditBlock, EditDocument, EditLineRule, EditParaProps, EditPart, EditRun, EditRunKind,
    EditRunProps, EditSection,
};

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct XmlSpan {
    pub(crate) start: usize,
    pub(crate) open: usize,
    pub(crate) close: usize,
    pub(crate) end: usize,
}

#[derive(Default)]
pub(crate) struct SourceXml {
    pub(crate) tree: Option<Document>,
    pub(crate) bytes: Vec<u8>,
    pub(crate) spans: Vec<XmlSpan>,
    pub(crate) root: Option<usize>,
    pub(crate) body: Option<usize>,
    pub(crate) footnotes_changed: bool,
    pub(crate) edit_doc: Option<FootnoteLookupData>,
}

/// Snapshot of document-order footnote numbering used while writing `document.xml`.
#[derive(Default)]
pub(crate) struct FootnoteLookupData {
    pub(crate) numbers: Vec<(u64, usize)>,
}

impl FootnoteLookupData {
    pub(crate) fn from_doc(doc: &EditDocument) -> Self {
        let mut numbers = Vec::new();
        let count = doc.footnote_count();
        for i in 0..count {
            if let Ok(note) = doc.footnote_at(i) {
                numbers.push((note.id, note.number));
            }
        }
        Self { numbers }
    }

    pub(crate) fn number_for(&self, id: u64) -> Option<usize> {
        self.numbers
            .iter()
            .find_map(|&(nid, num)| if nid == id { Some(num) } else { None })
    }
}

pub(crate) struct AttrEdit<'a> {
    pub(crate) key: &'a str,
    pub(crate) value: Option<&'a str>,
}

pub(crate) fn is_word(n: &DocNode, tag: &str) -> bool {
    let Some(name) = n.name.as_deref() else {
        return false;
    };
    let Some((ns, local)) = name.rsplit_once('|') else {
        return false;
    };
    local == tag && (ns == W || ns == WS)
}

pub(crate) fn is_ns_local(n: &DocNode, space: &str, tag: &str) -> bool {
    let Some(name) = n.name.as_deref() else {
        return false;
    };
    let Some((ns, local)) = name.rsplit_once('|') else {
        return false;
    };
    ns == space && local == tag
}

pub(crate) fn xml_attr<'a>(
    n: &'a DocNode,
    space: &str,
    strict: Option<&str>,
    key: &str,
) -> Option<&'a str> {
    let full = format!("{space}|{key}");
    if let Some(v) = n.attribute(&full) {
        return Some(v);
    }
    if let Some(s) = strict {
        let full_s = format!("{s}|{key}");
        return n.attribute(&full_s);
    }
    None
}

pub(crate) fn wa<'a>(n: &'a DocNode, key: &str) -> Option<&'a str> {
    xml_attr(n, W, Some(WS), key)
}

pub(crate) fn xml_child(x: &SourceXml, parent: Option<usize>, tag: &str) -> Option<usize> {
    let p = parent?;
    let tree = x.tree.as_ref()?;
    let mut ci = tree.nodes[p].first_child;
    while let Some(i) = ci {
        if is_word(&tree.nodes[i], tag) {
            return Some(i);
        }
        ci = tree.nodes[i].next_sibling;
    }
    None
}

pub(crate) fn xml_integer(s: Option<&str>) -> Option<i32> {
    let s = s?;
    if s.is_empty() || s.len() > 12 {
        return None;
    }
    s.parse::<i32>().ok()
}

pub(crate) fn is_on(s: Option<&str>) -> bool {
    !matches!(s, Some("0" | "false" | "off"))
}

pub(crate) fn escape_xml(out: &mut Vec<u8>, s: &[u8]) {
    let mut start = 0usize;
    for (i, &b) in s.iter().enumerate() {
        let repl: &[u8] = match b {
            b'&' => b"&amp;",
            b'<' => b"&lt;",
            b'>' => b"&gt;",
            b'"' => b"&quot;",
            b'\r' => b"&#13;",
            _ => continue,
        };
        out.extend_from_slice(&s[start..i]);
        out.extend_from_slice(repl);
        start = i + 1;
    }
    out.extend_from_slice(&s[start..]);
}

pub(crate) fn resolve_target(base: &str, target: &str) -> Option<String> {
    if target.is_empty() {
        return None;
    }
    if let Some(rest) = target.strip_prefix('/') {
        if rest.is_empty() {
            return None;
        }
        resolve_path("", rest)
    } else {
        resolve_path(base, target)
    }
}

pub(crate) fn part_path_valid(name: &str) -> bool {
    if name.is_empty() || name.len() >= 2048 {
        return false;
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    !trimmed.is_empty() && canonical_path(trimmed)
}

pub(crate) fn part_named<'a>(parts: &'a [EditPart], name: &str) -> Option<&'a EditPart> {
    parts.iter().find(|p| p.name == name)
}

pub(crate) fn rel_path_for(part: &str) -> Option<String> {
    let (dir, file) = match part.rfind('/') {
        Some(pos) => (&part[..=pos], &part[pos + 1..]),
        None => ("", part),
    };
    let out = format!("{dir}_rels/{file}.rels");
    if out.len() >= 2048 { None } else { Some(out) }
}

pub(crate) fn main_part(parts: &[EditPart]) -> Result<String> {
    let rels_part =
        part_named(parts, "_rels/.rels").ok_or_else(|| Error::format("Missing _rels/.rels"))?;
    let x = parse_source_xml(&rels_part.data, "Relationships")?;
    let tree = x
        .tree
        .as_ref()
        .ok_or_else(|| Error::format("Invalid _rels/.rels"))?;
    let mut name = "word/document.xml".to_owned();
    for v in &tree.nodes {
        let ty = v.attribute("Type");
        if let Some(t) = ty
            && (t == format!("{R}/officeDocument") || t == format!("{RS}/officeDocument"))
        {
            let target = v
                .attribute("Target")
                .ok_or_else(|| Error::format("Invalid officeDocument relationship"))?;
            let mode = v.attribute("TargetMode");
            if mode == Some("External") {
                return Err(Error::format("External DOCX main document unsupported"));
            }
            name = resolve_target("", target)
                .ok_or_else(|| Error::format("Invalid officeDocument target"))?;
            break;
        }
    }
    Ok(name)
}

fn check_xml_decl_encoding(text: &str) -> Result<()> {
    let head = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !head.starts_with("<?xml") {
        return Ok(());
    }
    let Some(end) = head.find("?>") else {
        return Ok(());
    };
    let decl = &head[..end];
    if let Some(enc) = crate::xml::sniff_xml_encoding(format!("{decl}?>").as_bytes()) {
        let lower = enc.to_ascii_lowercase();
        if lower != "utf-8" && lower != "us-ascii" {
            return Err(Error::unsupported("Editable DOCX requires UTF-8 XML"));
        }
    }
    Ok(())
}

fn compute_element_span(bytes: &[u8], start: usize, end: usize) -> Result<XmlSpan> {
    if start >= end || end > bytes.len() || bytes[start] != b'<' || bytes[end - 1] != b'>' {
        return Err(Error::format("Invalid XML element byte span"));
    }
    let mut i = start + 1;
    let mut quote = 0u8;
    let mut gt = None;
    while i < end {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            gt = Some(i);
            break;
        }
        i += 1;
    }
    let gt = gt.ok_or_else(|| Error::format("Unterminated XML start tag"))?;
    let open = gt + 1;
    if gt > start && bytes[gt - 1] == b'/' {
        return Ok(XmlSpan {
            start,
            open,
            close: open,
            end,
        });
    }
    // Scan backward from end for the '<' opening the matching end tag `</name>`.
    let mut close = end;
    while close > open {
        close -= 1;
        if bytes[close] == b'<' {
            return Ok(XmlSpan {
                start,
                open,
                close,
                end,
            });
        }
    }
    Err(Error::format("Unterminated XML end tag"))
}

pub(crate) fn parse_source_xml(data: &[u8], root_name: &str) -> Result<SourceXml> {
    if data.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("DOCX XML exceeds input limit"));
    }
    if data.contains(&0) {
        return Err(Error::unsupported("Editable DOCX requires UTF-8 XML"));
    }
    let text = std::str::from_utf8(data)
        .map_err(|_| Error::encoding("Editable DOCX requires valid UTF-8 XML"))?;
    check_xml_decl_encoding(text)?;
    reject_xml_entities(text)?;

    let tree = parse_xml_memory_tree(data, root_name)?;
    let opts = ParsingOptions {
        allow_dtd: true,
        nodes_limit: Limits::MAX_NODES as u32,
        entity_resolver: None,
    };
    let xml = XmlDoc::parse_with_options(text, opts)
        .map_err(|err| Error::format(format!("Invalid XML: {err}")))?;

    let mut spans = vec![XmlSpan::default(); tree.nodes.len()];
    let mut cursor = 0usize;
    let mut elem_nodes: Vec<XmlNode<'_, '_>> = Vec::new();
    collect_elements(xml.root_element(), 0, &mut elem_nodes)?;
    for el in elem_nodes {
        while cursor < tree.nodes.len() && tree.nodes[cursor].name.is_none() {
            cursor += 1;
        }
        if cursor >= tree.nodes.len() {
            return Err(Error::format("XML span alignment mismatch"));
        }
        let exp = expanded_name(el.tag_name().namespace(), el.tag_name().name());
        if tree.nodes[cursor].name.as_deref() != Some(exp.as_str()) {
            return Err(Error::format("XML span element mismatch"));
        }
        let range = el.range();
        spans[cursor] = compute_element_span(data, range.start, range.end)?;
        cursor += 1;
    }

    let root = tree.nodes.iter().position(|n| n.name.is_some());
    let mut out = SourceXml {
        tree: Some(tree),
        bytes: data.to_vec(),
        spans,
        root,
        body: None,
        footnotes_changed: false,
        edit_doc: None,
    };
    out.body = xml_child(&out, root, "body");
    Ok(out)
}

fn collect_elements<'a, 'input>(
    node: XmlNode<'a, 'input>,
    depth: usize,
    out: &mut Vec<XmlNode<'a, 'input>>,
) -> Result<()> {
    if depth >= 256 {
        return Err(Error::limit("XML nesting depth exceeds 256"));
    }
    out.push(node);
    for ch in node.children() {
        if ch.is_element() {
            collect_elements(ch, depth + 1, out)?;
        }
    }
    Ok(())
}

pub(crate) fn xml_raw(out: &mut Vec<u8>, x: &SourceXml, node: Option<usize>) {
    if let Some(n) = node {
        let sp = x.spans[n];
        out.extend_from_slice(&x.bytes[sp.start..sp.end]);
    }
}

pub(crate) fn xml_locate(
    x: &SourceXml,
    data: &[u8],
    tag: &str,
    parent: Option<usize>,
) -> Option<usize> {
    if data.is_empty() {
        return None;
    }
    let tree = x.tree.as_ref()?;
    if let Some(p) = parent {
        let mut ci = tree.nodes[p].first_child;
        while let Some(i) = ci {
            let sp = x.spans[i];
            if is_word(&tree.nodes[i], tag)
                && sp.end.saturating_sub(sp.start) == data.len()
                && &x.bytes[sp.start..sp.end] == data
            {
                return Some(i);
            }
            ci = tree.nodes[i].next_sibling;
        }
        None
    } else {
        for (i, node) in tree.nodes.iter().enumerate() {
            let sp = x.spans[i];
            if is_word(node, tag)
                && sp.end.saturating_sub(sp.start) == data.len()
                && &x.bytes[sp.start..sp.end] == data
            {
                return Some(i);
            }
        }
        None
    }
}

pub(crate) fn xml_ns(x: &SourceXml) -> &'static str {
    if let (Some(tree), Some(root)) = (x.tree.as_ref(), x.root)
        && let Some(name) = tree.nodes[root].name.as_deref()
        && name.starts_with(WS)
        && name.as_bytes().get(WS.len()) == Some(&b'|')
    {
        WS
    } else {
        W
    }
}

pub(crate) fn xml_r_ns(x: &SourceXml) -> &'static str {
    if xml_ns(x) == WS { RS } else { R }
}

pub(crate) fn decode_run_props(x: &SourceXml, pr: Option<usize>) -> EditRunProps {
    let mut p = EditRunProps::default();
    let (Some(tree), Some(pr)) = (x.tree.as_ref(), pr) else {
        return p;
    };
    let mut ci = tree.nodes[pr].first_child;
    while let Some(i) = ci {
        let n = &tree.nodes[i];
        let s = wa(n, "val");
        if is_word(n, "rFonts") {
            let font = wa(n, "ascii")
                .or_else(|| wa(n, "hAnsi"))
                .or_else(|| wa(n, "eastAsia"))
                .or_else(|| wa(n, "cs"));
            if let Some(f) = font
                && f.len() < 128
            {
                f.clone_into(&mut p.font);
                p.present |= EDIT_FONT;
            }
        } else if is_word(n, "sz") {
            if let Some(v) = xml_integer(s)
                && (1..=1638).contains(&v)
            {
                p.present |= EDIT_SIZE;
                p.size_half_points = v as u32;
            }
        } else if is_word(n, "b") {
            p.present |= EDIT_BOLD;
            p.bold = is_on(s);
        } else if is_word(n, "i") {
            p.present |= EDIT_ITALIC;
            p.italic = is_on(s);
        } else if is_word(n, "color")
            && let Some(hex) = s
            && hex.len() == 6
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
            && let Ok(val) = u32::from_str_radix(hex, 16)
        {
            p.present |= EDIT_COLOR;
            p.color_rgb = val;
        }
        ci = n.next_sibling;
    }
    p
}

pub(crate) fn decode_para_props(x: &SourceXml, pr: Option<usize>) -> EditParaProps {
    let mut p = EditParaProps::default();
    let (Some(tree), Some(pr)) = (x.tree.as_ref(), pr) else {
        return p;
    };
    let mut ci = tree.nodes[pr].first_child;
    while let Some(i) = ci {
        let a = &tree.nodes[i];
        let s = wa(a, "val");
        if is_word(a, "jc") {
            if let Some(val) = s {
                match val {
                    "left" | "start" => {
                        p.alignment = EditAlignment::Left;
                        p.present |= EDIT_ALIGN;
                    }
                    "center" => {
                        p.alignment = EditAlignment::Center;
                        p.present |= EDIT_ALIGN;
                    }
                    "right" | "end" => {
                        p.alignment = EditAlignment::Right;
                        p.present |= EDIT_ALIGN;
                    }
                    "both" | "distribute" => {
                        p.alignment = EditAlignment::Justify;
                        p.present |= EDIT_ALIGN;
                    }
                    _ => {}
                }
            }
        } else if is_word(a, "ind") {
            p.present |= EDIT_INDENT;
            if let Some(v) = xml_integer(wa(a, "left")).or_else(|| xml_integer(wa(a, "start"))) {
                p.indent_left = v;
            }
            if let Some(v) = xml_integer(wa(a, "right")).or_else(|| xml_integer(wa(a, "end"))) {
                p.indent_right = v;
            }
            if let Some(v) = xml_integer(wa(a, "firstLine")) {
                p.indent_first_line = v;
            }
            if let Some(v) = xml_integer(wa(a, "hanging"))
                && v >= 0
            {
                p.indent_first_line = -v;
            }
        } else if is_word(a, "spacing") {
            p.present |= EDIT_SPACING;
            if let Some(v) = xml_integer(wa(a, "before"))
                && v >= 0
            {
                p.space_before = v as u32;
            }
            if let Some(v) = xml_integer(wa(a, "after"))
                && v >= 0
            {
                p.space_after = v as u32;
            }
            if let Some(v) = xml_integer(wa(a, "line"))
                && v >= 0
            {
                p.line = v as u32;
            }
            p.line_rule = match wa(a, "lineRule") {
                Some("exact") => EditLineRule::Exact,
                Some("atLeast") => EditLineRule::AtLeast,
                _ => EditLineRule::Auto,
            };
        } else if is_word(a, "keepNext") {
            p.present |= EDIT_KEEP_NEXT;
            p.keep_next = is_on(s);
        } else if is_word(a, "keepLines") {
            p.present |= EDIT_KEEP_LINES;
            p.keep_lines = is_on(s);
        } else if is_word(a, "pageBreakBefore") {
            p.present |= EDIT_PAGE_BEFORE;
            p.page_break_before = is_on(s);
        } else if is_word(a, "numPr")
            && let Some(nid_node) = xml_child(x, Some(i), "numId")
            && let Some(v) = xml_integer(wa(&tree.nodes[nid_node], "val"))
            && v >= 0
        {
            p.present |= EDIT_NUMBERING;
            p.numbering_id = v as u32;
            if let Some(ilvl_node) = xml_child(x, Some(i), "ilvl")
                && let Some(lv) = xml_integer(wa(&tree.nodes[ilvl_node], "val"))
                && (0..=8).contains(&lv)
            {
                p.numbering_level = lv as u32;
            }
        }
        ci = a.next_sibling;
    }
    p
}

pub(crate) fn decode_section_props(x: &SourceXml, pr: Option<usize>) -> EditSection {
    let mut s = EditSection {
        id: 0,
        page_width: 12240,
        page_height: 15840,
        margin_top: 1440,
        margin_right: 1440,
        margin_bottom: 1440,
        margin_left: 1440,
        header_distance: 720,
        footer_distance: 720,
        landscape: false,
        header_refs: Default::default(),
        footer_refs: Default::default(),
    };
    let (Some(tree), Some(pr)) = (x.tree.as_ref(), pr) else {
        return s;
    };
    let mut ci = tree.nodes[pr].first_child;
    while let Some(i) = ci {
        let n = &tree.nodes[i];
        if is_word(n, "pgSz") {
            if let Some(v) = xml_integer(wa(n, "w"))
                && v > 0
            {
                s.page_width = v;
            }
            if let Some(v) = xml_integer(wa(n, "h"))
                && v > 0
            {
                s.page_height = v;
            }
            s.landscape = wa(n, "orient") == Some("landscape");
        } else if is_word(n, "pgMar") {
            if let Some(v) = xml_integer(wa(n, "top")) {
                s.margin_top = v;
            }
            if let Some(v) = xml_integer(wa(n, "right")) {
                s.margin_right = v;
            }
            if let Some(v) = xml_integer(wa(n, "bottom")) {
                s.margin_bottom = v;
            }
            if let Some(v) = xml_integer(wa(n, "left")) {
                s.margin_left = v;
            }
            if let Some(v) = xml_integer(wa(n, "header")) {
                s.header_distance = v;
            }
            if let Some(v) = xml_integer(wa(n, "footer")) {
                s.footer_distance = v;
            }
        } else if is_word(n, "headerReference") || is_word(n, "footerReference") {
            let ty = wa(n, "type");
            let slot = match ty {
                None | Some("default") => 0,
                Some("first") => 1,
                Some("even") => 2,
                Some(_) => {
                    ci = n.next_sibling;
                    continue;
                }
            };
            if let Some(id) = xml_attr(n, R, Some(RS), "id")
                && id.len() < 128
            {
                if is_word(n, "headerReference") {
                    id.clone_into(&mut s.header_refs[slot]);
                } else {
                    id.clone_into(&mut s.footer_refs[slot]);
                }
            }
        }
        ci = n.next_sibling;
    }
    s
}

pub(crate) fn decode_runs(x: &SourceXml, p: usize) -> Vec<EditRun> {
    let Some(tree) = x.tree.as_ref() else {
        return Vec::new();
    };
    let mut runs = Vec::new();
    let mut at = x.spans[p].open;
    let mut ci = tree.nodes[p].first_child;
    while let Some(i) = ci {
        let node = &tree.nodes[i];
        if node.name.is_none() {
            ci = node.next_sibling;
            continue;
        }
        let sp = x.spans[i];
        if sp.start > at {
            runs.push(EditRun {
                id: 0,
                kind: EditRunKind::OpaqueRun,
                text: String::new(),
                props: EditRunProps::default(),
                opaque_xml: x.bytes[at..sp.start].to_vec(),
            });
        }
        at = sp.end;
        if is_word(node, "pPr") {
            ci = node.next_sibling;
            continue;
        }
        let raw_slice = x.bytes[sp.start..sp.end].to_vec();
        let mut run = EditRun {
            id: 0,
            kind: EditRunKind::OpaqueRun,
            text: String::new(),
            props: EditRunProps::default(),
            opaque_xml: raw_slice,
        };
        if is_word(node, "r") {
            run.props = decode_run_props(x, xml_child(x, Some(i), "rPr"));
            let mut simple = true;
            let mut texts = 0usize;
            let mut text = String::new();
            let mut child = node.first_child;
            while let Some(j) = child {
                let cn = &tree.nodes[j];
                if cn.name.is_none() {
                    child = cn.next_sibling;
                    continue;
                }
                if is_word(cn, "t") {
                    texts += 1;
                    if texts > 1 {
                        simple = false;
                    }
                    let mut tc = cn.first_child;
                    while let Some(t) = tc {
                        let vn = &tree.nodes[t];
                        if vn.name.is_some() {
                            simple = false;
                        } else if let Some(s) = vn.text.as_deref() {
                            text.push_str(s);
                        }
                        tc = vn.next_sibling;
                    }
                } else if !is_word(cn, "rPr") {
                    simple = false;
                }
                child = cn.next_sibling;
            }
            if contains_pi_or_comment(&x.bytes[sp.start..sp.end]) {
                simple = false;
            }
            if simple {
                run.kind = EditRunKind::Text;
                run.text = text;
            }
        }
        runs.push(run);
        ci = node.next_sibling;
    }
    if x.spans[p].close > at {
        runs.push(EditRun {
            id: 0,
            kind: EditRunKind::OpaqueRun,
            text: String::new(),
            props: EditRunProps::default(),
            opaque_xml: x.bytes[at..x.spans[p].close].to_vec(),
        });
    }
    runs
}

fn contains_pi_or_comment(slice: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 2 <= slice.len() {
        if slice[i] == b'<' && (slice[i + 1] == b'?' || slice[i..].starts_with(b"<!--")) {
            return true;
        }
        i += 1;
    }
    false
}

#[derive(Clone, Copy)]
pub(crate) struct AttrSpan {
    pub(crate) start: usize,
    pub(crate) name: usize,
    pub(crate) length: usize,
    pub(crate) value: usize,
    pub(crate) end: usize,
}

pub(crate) fn next_attr(s: &[u8], end: usize, at: &mut usize) -> Option<AttrSpan> {
    let mut p = *at;
    while p < end && s[p].is_ascii_whitespace() {
        p += 1;
    }
    if p == end || s[p] == b'/' || s[p] == b'>' {
        return None;
    }
    let start = *at;
    let name = p;
    while p < end && !s[p].is_ascii_whitespace() && s[p] != b'=' {
        p += 1;
    }
    let length = p - name;
    while p < end && s[p].is_ascii_whitespace() {
        p += 1;
    }
    if p == end || s[p] != b'=' {
        return None;
    }
    p += 1;
    while p < end && s[p].is_ascii_whitespace() {
        p += 1;
    }
    if p == end || (s[p] != b'\'' && s[p] != b'"') {
        return None;
    }
    let quote = s[p];
    p += 1;
    let value = p;
    while p < end && s[p] != quote {
        p += 1;
    }
    if p == end {
        return None;
    }
    let a_end = p + 1;
    *at = a_end;
    Some(AttrSpan {
        start,
        name,
        length,
        value,
        end: a_end,
    })
}

pub(crate) fn tag_name_end(x: &SourceXml, n: usize) -> usize {
    let sp = x.spans[n];
    let mut p = sp.start + 1;
    while p < sp.open
        && !x.bytes[p].is_ascii_whitespace()
        && x.bytes[p] != b'/'
        && x.bytes[p] != b'>'
    {
        p += 1;
    }
    p
}

fn namespaced_attribute(
    x: &SourceXml,
    n: usize,
    a: &AttrSpan,
    key: &str,
    relationship: bool,
) -> bool {
    let s = &x.bytes;
    let raw_name = &s[a.name..a.name + a.length];
    let Some(colon_rel) = raw_name.iter().position(|&b| b == b':') else {
        return false;
    };
    if &raw_name[colon_rel + 1..] != key.as_bytes() {
        return false;
    }
    let prefix = &raw_name[..colon_rel];
    let Some(tree) = x.tree.as_ref() else {
        return false;
    };
    let mut cur = Some(n);
    while let Some(idx) = cur {
        if tree.nodes[idx].name.is_some() {
            let mut at = tag_name_end(x, idx);
            while let Some(v) = next_attr(s, x.spans[idx].open, &mut at) {
                let vn = &s[v.name..v.name + v.length];
                if vn.starts_with(b"xmlns:") && &vn[6..] == prefix {
                    let val = &s[v.value..v.end - 1];
                    return if relationship {
                        val == R.as_bytes() || val == RS.as_bytes()
                    } else {
                        val == W.as_bytes() || val == WS.as_bytes()
                    };
                }
            }
        }
        cur = tree.nodes[idx].parent;
    }
    false
}

pub(crate) fn unused_prefix(x: &SourceXml, base: &str) -> String {
    let mut suffix = 0u32;
    loop {
        let candidate = format!("{base}{suffix}");
        let needle = candidate.as_bytes();
        if !x.bytes.windows(needle.len()).any(|w| w == needle) {
            return candidate;
        }
        suffix += 1;
    }
}

pub(crate) fn xml_start(out: &mut Vec<u8>, x: &SourceXml, node: Option<usize>, tag: &str) {
    if let Some(n) = node {
        let sp = x.spans[n];
        let trim = if sp.open >= sp.start + 2 && x.bytes[sp.open - 2] == b'/' {
            2
        } else {
            1
        };
        out.extend_from_slice(&x.bytes[sp.start..sp.open - trim]);
        out.push(b'>');
    } else {
        out.extend_from_slice(b"<w:");
        out.extend_from_slice(tag.as_bytes());
        out.extend_from_slice(b" xmlns:w=\"");
        out.extend_from_slice(xml_ns(x).as_bytes());
        out.extend_from_slice(b"\" xmlns:r=\"");
        out.extend_from_slice(R.as_bytes());
        out.extend_from_slice(b"\">");
    }
}

pub(crate) fn xml_end(out: &mut Vec<u8>, x: &SourceXml, node: Option<usize>, tag: &str) {
    if let Some(n) = node {
        let sp = x.spans[n];
        if sp.close < sp.end {
            out.extend_from_slice(&x.bytes[sp.close..sp.end]);
        } else {
            let end = tag_name_end(x, n);
            out.extend_from_slice(b"</");
            out.extend_from_slice(&x.bytes[sp.start + 1..end]);
            out.push(b'>');
        }
    } else {
        out.extend_from_slice(b"</w:");
        out.extend_from_slice(tag.as_bytes());
        out.push(b'>');
    }
}

pub(crate) fn section_start(out: &mut Vec<u8>, x: &SourceXml, node: Option<usize>) {
    xml_start(out, x, node, "sectPr");
    let Some(n) = node else {
        return;
    };
    let Some(tree) = x.tree.as_ref() else {
        return;
    };
    if tree.nodes[n].parent == x.body {
        return;
    }
    out.pop();
    let mut ancestor = tree.nodes[n].parent;
    while let Some(anc) = ancestor {
        if tree.nodes[anc].name.is_some() {
            let mut at = tag_name_end(x, anc);
            while let Some(a) = next_attr(&x.bytes, x.spans[anc].open, &mut at) {
                let aname = &x.bytes[a.name..a.name + a.length];
                if aname != b"xmlns" && !aname.starts_with(b"xmlns:") {
                    continue;
                }
                let mut shadowed = false;
                let mut cur = Some(n);
                while let Some(i) = cur {
                    if i == anc {
                        break;
                    }
                    if tree.nodes[i].name.is_some() {
                        let mut inner = tag_name_end(x, i);
                        while let Some(v) = next_attr(&x.bytes, x.spans[i].open, &mut inner) {
                            if &x.bytes[v.name..v.name + v.length] == aname {
                                shadowed = true;
                                break;
                            }
                        }
                    }
                    if shadowed {
                        break;
                    }
                    cur = tree.nodes[i].parent;
                }
                if !shadowed {
                    out.extend_from_slice(&x.bytes[a.start..a.end]);
                }
            }
        }
        ancestor = tree.nodes[anc].parent;
    }
    out.push(b'>');
}

pub(crate) fn xml_attrs(
    out: &mut Vec<u8>,
    x: &SourceXml,
    node: Option<usize>,
    tag: &str,
    edits: &[AttrEdit<'_>],
) {
    let mut prefix = "w".to_owned();
    let mut declare = false;
    if let Some(n) = node {
        let name_end = tag_name_end(x, n);
        let sp = x.spans[n];
        let name_bytes = &x.bytes[sp.start + 1..name_end];
        if let Some(colon) = name_bytes.iter().position(|&b| b == b':')
            && colon < 64
        {
            if let Ok(p) = std::str::from_utf8(&name_bytes[..colon]) {
                p.clone_into(&mut prefix);
            }
        } else {
            prefix = unused_prefix(x, "exrEditW");
            declare = true;
        }
        out.extend_from_slice(&x.bytes[sp.start..name_end]);
    } else {
        declare = true;
        out.extend_from_slice(b"<w:");
        out.extend_from_slice(tag.as_bytes());
    }
    if declare {
        out.extend_from_slice(b" xmlns:");
        out.extend_from_slice(prefix.as_bytes());
        out.extend_from_slice(b"=\"");
        out.extend_from_slice(xml_ns(x).as_bytes());
        out.push(b'"');
    }
    let has_rel = edits
        .iter()
        .any(|e| e.key.starts_with("r:") && e.value.is_some());
    let rel_prefix = if has_rel {
        let rp = unused_prefix(x, "exrEditR");
        out.extend_from_slice(b" xmlns:");
        out.extend_from_slice(rp.as_bytes());
        out.extend_from_slice(b"=\"");
        out.extend_from_slice(xml_r_ns(x).as_bytes());
        out.push(b'"');
        rp
    } else {
        String::new()
    };
    if let Some(n) = node {
        let mut at = tag_name_end(x, n);
        while let Some(a) = next_attr(&x.bytes, x.spans[n].open, &mut at) {
            let skip = edits.iter().any(|e| {
                if let Some(k) = e.key.strip_prefix("r:") {
                    namespaced_attribute(x, n, &a, k, true)
                } else {
                    namespaced_attribute(x, n, &a, e.key, false)
                }
            });
            if !skip {
                out.extend_from_slice(&x.bytes[a.start..a.end]);
            }
        }
    }
    for e in edits {
        if let Some(val) = e.value {
            let (p, k) = if let Some(stripped) = e.key.strip_prefix("r:") {
                (rel_prefix.as_str(), stripped)
            } else {
                (prefix.as_str(), e.key)
            };
            out.push(b' ');
            out.extend_from_slice(p.as_bytes());
            out.push(b':');
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(b"=\"");
            escape_xml(out, val.as_bytes());
            out.push(b'"');
        }
    }
    match node {
        Some(n) if x.spans[n].open < x.spans[n].end => {
            let sp = x.spans[n];
            out.push(b'>');
            out.extend_from_slice(&x.bytes[sp.open..sp.close]);
            out.extend_from_slice(&x.bytes[sp.close..sp.end]);
        }
        _ => out.extend_from_slice(b"/>"),
    }
}

pub(crate) fn scalar(
    out: &mut Vec<u8>,
    x: &SourceXml,
    node: Option<usize>,
    tag: &str,
    value: &str,
) {
    xml_attrs(
        out,
        x,
        node,
        tag,
        &[AttrEdit {
            key: "val",
            value: Some(value),
        }],
    );
}

fn run_prop_eq(a: &EditRunProps, b: &EditRunProps, bit: u32) -> bool {
    if (a.present & bit) != (b.present & bit) {
        return false;
    }
    if (a.present & bit) == 0 {
        return true;
    }
    match bit {
        EDIT_FONT => a.font == b.font,
        EDIT_SIZE => a.size_half_points == b.size_half_points,
        EDIT_BOLD => a.bold == b.bold,
        EDIT_ITALIC => a.italic == b.italic,
        _ => a.color_rgb == b.color_rgb,
    }
}

fn para_prop_eq(a: &EditParaProps, b: &EditParaProps, bit: u32) -> bool {
    if (a.present & bit) != (b.present & bit) {
        return false;
    }
    if (a.present & bit) == 0 {
        return true;
    }
    match bit {
        EDIT_ALIGN => a.alignment == b.alignment,
        EDIT_INDENT => {
            a.indent_left == b.indent_left
                && a.indent_right == b.indent_right
                && a.indent_first_line == b.indent_first_line
        }
        EDIT_SPACING => {
            a.space_before == b.space_before
                && a.space_after == b.space_after
                && a.line == b.line
                && a.line_rule == b.line_rule
        }
        EDIT_KEEP_NEXT => a.keep_next == b.keep_next,
        EDIT_KEEP_LINES => a.keep_lines == b.keep_lines,
        EDIT_PAGE_BEFORE => a.page_break_before == b.page_break_before,
        _ => a.numbering_id == b.numbering_id && a.numbering_level == b.numbering_level,
    }
}

const RUN_TAGS: [&str; 6] = ["rFonts", "b", "i", "color", "sz", "szCs"];
const RUN_BITS: [u32; 6] = [
    EDIT_FONT,
    EDIT_BOLD,
    EDIT_ITALIC,
    EDIT_COLOR,
    EDIT_SIZE,
    EDIT_SIZE,
];
const PARA_TAGS: [&str; 7] = [
    "keepNext",
    "keepLines",
    "pageBreakBefore",
    "numPr",
    "spacing",
    "ind",
    "jc",
];
const PARA_BITS: [u32; 7] = [
    EDIT_KEEP_NEXT,
    EDIT_KEEP_LINES,
    EDIT_PAGE_BEFORE,
    EDIT_NUMBERING,
    EDIT_SPACING,
    EDIT_INDENT,
    EDIT_ALIGN,
];

pub(crate) fn property_rank(name: &str, mode: u8) -> isize {
    let order = match mode {
        2 => {
            "|headerReference|footerReference|footnotePr|endnotePr|type|pgSz|pgMar|paperSrc|pgBorders|lnNumType|pgNumType|cols|formProt|vAlign|noEndnote|titlePg|textDirection|bidi|rtlGutter|docGrid|printerSettings|sectPrChange|"
        }
        1 => {
            "|pStyle|keepNext|keepLines|pageBreakBefore|framePr|widowControl|numPr|suppressLineNumbers|pBdr|shd|tabs|suppressAutoHyphens|kinsoku|wordWrap|overflowPunct|topLinePunct|autoSpaceDE|autoSpaceDN|bidi|adjustRightInd|snapToGrid|spacing|ind|contextualSpacing|mirrorIndents|suppressOverlap|jc|textDirection|textAlignment|textboxTightWrap|outlineLvl|divId|cnfStyle|rPr|sectPr|pPrChange|"
        }
        _ => {
            "|rStyle|rFonts|b|bCs|i|iCs|caps|smallCaps|strike|dstrike|outline|shadow|emboss|imprint|noProof|snapToGrid|vanish|webHidden|color|spacing|w|kern|position|sz|szCs|highlight|u|effect|bdr|shd|fitText|vertAlign|rtl|cs|em|lang|eastAsianLayout|specVanish|oMath|rPrChange|"
        }
    };
    let needle = format!("|{name}|");
    order.find(&needle).map_or(-1, usize::cast_signed)
}

fn emit_run_prop(
    out: &mut Vec<u8>,
    src: &SourceXml,
    node: Option<usize>,
    idx: usize,
    props: &EditRunProps,
) {
    if (props.present & RUN_BITS[idx]) == 0 {
        return;
    }
    match idx {
        0 => {
            let font = props.font.as_str();
            xml_attrs(
                out,
                src,
                node,
                RUN_TAGS[idx],
                &[
                    AttrEdit {
                        key: "ascii",
                        value: Some(font),
                    },
                    AttrEdit {
                        key: "hAnsi",
                        value: Some(font),
                    },
                    AttrEdit {
                        key: "eastAsia",
                        value: Some(font),
                    },
                    AttrEdit {
                        key: "cs",
                        value: Some(font),
                    },
                    AttrEdit {
                        key: "asciiTheme",
                        value: None,
                    },
                    AttrEdit {
                        key: "hAnsiTheme",
                        value: None,
                    },
                    AttrEdit {
                        key: "eastAsiaTheme",
                        value: None,
                    },
                    AttrEdit {
                        key: "cstheme",
                        value: None,
                    },
                ],
            );
        }
        1 => scalar(
            out,
            src,
            node,
            RUN_TAGS[idx],
            if props.bold { "1" } else { "0" },
        ),
        2 => scalar(
            out,
            src,
            node,
            RUN_TAGS[idx],
            if props.italic { "1" } else { "0" },
        ),
        3 => {
            let hex = format!("{:06X}", props.color_rgb);
            xml_attrs(
                out,
                src,
                node,
                RUN_TAGS[idx],
                &[
                    AttrEdit {
                        key: "val",
                        value: Some(&hex),
                    },
                    AttrEdit {
                        key: "themeColor",
                        value: None,
                    },
                    AttrEdit {
                        key: "themeTint",
                        value: None,
                    },
                    AttrEdit {
                        key: "themeShade",
                        value: None,
                    },
                ],
            );
        }
        _ => {
            let val = props.size_half_points.to_string();
            scalar(out, src, node, RUN_TAGS[idx], &val);
        }
    }
}

fn emit_para_prop(
    out: &mut Vec<u8>,
    src: &SourceXml,
    node: Option<usize>,
    idx: usize,
    props: &EditParaProps,
) {
    if (props.present & PARA_BITS[idx]) == 0 {
        return;
    }
    match idx {
        0 => scalar(
            out,
            src,
            node,
            PARA_TAGS[idx],
            if props.keep_next { "1" } else { "0" },
        ),
        1 => scalar(
            out,
            src,
            node,
            PARA_TAGS[idx],
            if props.keep_lines { "1" } else { "0" },
        ),
        2 => scalar(
            out,
            src,
            node,
            PARA_TAGS[idx],
            if props.page_break_before { "1" } else { "0" },
        ),
        3 => {
            let lvl = props.numbering_level.to_string();
            let nid = props.numbering_id.to_string();
            xml_start(out, src, node, "numPr");
            let mut seen = 0u32;
            if let (Some(num_node), Some(tree)) = (node, src.tree.as_ref()) {
                let mut at = src.spans[num_node].open;
                let mut child = tree.nodes[num_node].first_child;
                while let Some(cidx) = child {
                    let cn = &tree.nodes[cidx];
                    if cn.name.is_some() {
                        out.extend_from_slice(&src.bytes[at..src.spans[cidx].start]);
                        if is_word(cn, "ilvl") {
                            scalar(out, src, Some(cidx), "ilvl", &lvl);
                            seen |= 1;
                        } else if is_word(cn, "numId") {
                            if (seen & 1) == 0 {
                                scalar(out, src, None, "ilvl", &lvl);
                            }
                            scalar(out, src, Some(cidx), "numId", &nid);
                            seen |= 3;
                        } else {
                            xml_raw(out, src, Some(cidx));
                        }
                        at = src.spans[cidx].end;
                    }
                    child = cn.next_sibling;
                }
                out.extend_from_slice(&src.bytes[at..src.spans[num_node].close]);
            }
            if (seen & 1) == 0 {
                scalar(out, src, None, "ilvl", &lvl);
            }
            if (seen & 2) == 0 {
                scalar(out, src, None, "numId", &nid);
            }
            xml_end(out, src, node, "numPr");
        }
        4 => {
            let nd = node.and_then(|nidx| src.tree.as_ref().map(|t| &t.nodes[nidx]));
            let has_b = props.space_before != 0
                || nd.is_some_and(|v| wa(v, "before").is_some())
                || (props.space_after == 0 && props.line == 0);
            let has_a = props.space_after != 0 || nd.is_some_and(|v| wa(v, "after").is_some());
            let has_l = props.line != 0 || nd.is_some_and(|v| wa(v, "line").is_some());
            let rule = match props.line_rule {
                EditLineRule::Exact => "exact",
                EditLineRule::AtLeast => "atLeast",
                EditLineRule::Auto => "auto",
            };
            let sb = props.space_before.to_string();
            let sa = props.space_after.to_string();
            let ln = props.line.to_string();
            xml_attrs(
                out,
                src,
                node,
                "spacing",
                &[
                    AttrEdit {
                        key: "before",
                        value: has_b.then_some(sb.as_str()),
                    },
                    AttrEdit {
                        key: "after",
                        value: has_a.then_some(sa.as_str()),
                    },
                    AttrEdit {
                        key: "line",
                        value: has_l.then_some(ln.as_str()),
                    },
                    AttrEdit {
                        key: "lineRule",
                        value: has_l.then_some(rule),
                    },
                ],
            );
        }
        5 => {
            let nd = node.and_then(|nidx| src.tree.as_ref().map(|t| &t.nodes[nidx]));
            let has_l = props.indent_left != 0
                || nd.is_some_and(|v| wa(v, "left").is_some() || wa(v, "start").is_some())
                || (props.indent_right == 0 && props.indent_first_line == 0);
            let has_r = props.indent_right != 0
                || nd.is_some_and(|v| wa(v, "right").is_some() || wa(v, "end").is_some());
            let has_f = props.indent_first_line != 0
                || nd.is_some_and(|v| wa(v, "firstLine").is_some() || wa(v, "hanging").is_some());
            let left = props.indent_left.to_string();
            let right = props.indent_right.to_string();
            let mag = i64::from(props.indent_first_line).abs().to_string();
            let (first_val, hang_val) = if has_f {
                if props.indent_first_line < 0 {
                    (None, Some(mag.as_str()))
                } else {
                    (Some(mag.as_str()), None)
                }
            } else {
                (None, None)
            };
            xml_attrs(
                out,
                src,
                node,
                "ind",
                &[
                    AttrEdit {
                        key: "left",
                        value: has_l.then_some(left.as_str()),
                    },
                    AttrEdit {
                        key: "right",
                        value: has_r.then_some(right.as_str()),
                    },
                    AttrEdit {
                        key: "firstLine",
                        value: first_val,
                    },
                    AttrEdit {
                        key: "hanging",
                        value: hang_val,
                    },
                    AttrEdit {
                        key: "start",
                        value: None,
                    },
                    AttrEdit {
                        key: "end",
                        value: None,
                    },
                ],
            );
        }
        _ => {
            let val = match props.alignment {
                EditAlignment::Center => "center",
                EditAlignment::Right => "right",
                EditAlignment::Justify => "both",
                EditAlignment::Left => "left",
            };
            scalar(out, src, node, "jc", val);
        }
    }
}

#[derive(Clone, Copy)]
enum PropsRef<'a> {
    Para(&'a EditParaProps),
    Run(&'a EditRunProps),
}

fn write_properties(
    out: &mut Vec<u8>,
    x: &SourceXml,
    n: Option<usize>,
    props: PropsRef<'_>,
    mut section: Option<usize>,
    mut section_data: Option<&[u8]>,
) {
    let (tags, bits, is_para) = match props {
        PropsRef::Para(_) => (&PARA_TAGS[..], &PARA_BITS[..], true),
        PropsRef::Run(_) => (&RUN_TAGS[..], &RUN_BITS[..], false),
    };
    let mut changed = 0u32;
    match props {
        PropsRef::Para(p) => {
            let old = decode_para_props(x, n);
            for (k, &bit) in bits.iter().enumerate() {
                if !para_prop_eq(&old, p, bit) {
                    changed |= 1u32 << k;
                }
            }
        }
        PropsRef::Run(p) => {
            let old = decode_run_props(x, n);
            for (k, &bit) in bits.iter().enumerate() {
                if !run_prop_eq(&old, p, bit) {
                    changed |= 1u32 << k;
                }
            }
        }
    }
    let section_unchanged = !is_para
        || (xml_child(x, n, "sectPr") == section
            && section_data.is_none_or(|sd| {
                section.is_some_and(|sn| {
                    let sp = x.spans[sn];
                    sd == &x.bytes[sp.start..sp.end]
                })
            }));
    if changed == 0 && section_unchanged {
        xml_raw(out, x, n);
        return;
    }
    let tag_name = if is_para { "pPr" } else { "rPr" };
    xml_start(out, x, n, tag_name);
    let mut seen = 0u32;
    if let (Some(node), Some(tree)) = (n, x.tree.as_ref()) {
        let mut at = x.spans[node].open;
        let mut ci = tree.nodes[node].first_child;
        while let Some(i) = ci {
            let cn = &tree.nodes[i];
            if cn.name.is_none() {
                ci = cn.next_sibling;
                continue;
            }
            out.extend_from_slice(&x.bytes[at..x.spans[i].start]);
            let k = tags.iter().position(|t| is_word(cn, t));
            let rank = cn
                .name
                .as_deref()
                .and_then(|nm| nm.rsplit_once('|'))
                .filter(|&(_, local)| is_word(cn, local))
                .map_or(-1, |(_, local)| property_rank(local, u8::from(is_para)));
            for (j, t) in tags.iter().enumerate() {
                if (changed & (1u32 << j)) != 0
                    && (seen & (1u32 << j)) == 0
                    && xml_child(x, n, t).is_none()
                    && rank > property_rank(t, u8::from(is_para))
                {
                    match props {
                        PropsRef::Para(p) => emit_para_prop(out, x, None, j, p),
                        PropsRef::Run(p) => emit_run_prop(out, x, None, j, p),
                    }
                    seen |= 1u32 << j;
                }
            }
            if is_para && is_word(cn, "sectPr") {
                if let Some(sd) = section_data {
                    out.extend_from_slice(sd);
                } else {
                    xml_raw(out, x, section);
                }
                section = None;
                section_data = None;
            } else if let Some(kk) = k
                && (changed & (1u32 << kk)) != 0
            {
                match props {
                    PropsRef::Para(p) => emit_para_prop(out, x, Some(i), kk, p),
                    PropsRef::Run(p) => emit_run_prop(out, x, Some(i), kk, p),
                }
            } else {
                xml_raw(out, x, Some(i));
            }
            if let Some(kk) = k {
                seen |= 1u32 << kk;
            }
            at = x.spans[i].end;
            ci = cn.next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[node].close]);
    }
    for j in 0..tags.len() {
        if (changed & (1u32 << j)) != 0 && (seen & (1u32 << j)) == 0 {
            match props {
                PropsRef::Para(p) => emit_para_prop(out, x, None, j, p),
                PropsRef::Run(p) => emit_run_prop(out, x, None, j, p),
            }
        }
    }
    if let Some(sd) = section_data {
        out.extend_from_slice(sd);
    } else {
        xml_raw(out, x, section);
    }
    xml_end(out, x, n, tag_name);
}

fn text_start(out: &mut Vec<u8>, x: &SourceXml, node: Option<usize>) {
    if let Some(n) = node {
        let end = tag_name_end(x, n);
        out.extend_from_slice(&x.bytes[x.spans[n].start..end]);
        let mut at = end;
        while let Some(a) = next_attr(&x.bytes, x.spans[n].open, &mut at) {
            if &x.bytes[a.name..a.name + a.length] != b"xml:space" {
                out.extend_from_slice(&x.bytes[a.start..a.end]);
            }
        }
        out.extend_from_slice(b" xml:space=\"preserve\">");
    } else {
        out.extend_from_slice(b"<w:t xmlns:w=\"");
        out.extend_from_slice(xml_ns(x).as_bytes());
        out.extend_from_slice(b"\" xml:space=\"preserve\">");
    }
}

fn write_run(out: &mut Vec<u8>, x: &SourceXml, run: &EditRun, parent: Option<usize>) -> Result<()> {
    match run.kind {
        EditRunKind::OpaqueRun => {
            out.extend_from_slice(&run.opaque_xml);
            Ok(())
        }
        EditRunKind::Footnote => write_footnote_reference(out, x, run, parent),
        EditRunKind::Text => {
            let node = xml_locate(x, &run.opaque_xml, "r", parent);
            let pr = xml_child(x, node, "rPr");
            let mut same = false;
            if let (Some(idx), Some(tree)) = (node, x.tree.as_ref()) {
                let mut orig = String::new();
                let mut child = tree.nodes[idx].first_child;
                while let Some(ci) = child {
                    if is_word(&tree.nodes[ci], "t") {
                        let mut text_node = tree.nodes[ci].first_child;
                        while let Some(ti) = text_node {
                            if let Some(s) = tree.nodes[ti].text.as_deref() {
                                orig.push_str(s);
                            }
                            text_node = tree.nodes[ti].next_sibling;
                        }
                    }
                    child = tree.nodes[ci].next_sibling;
                }
                same = orig == run.text;
            }
            xml_start(out, x, node, "r");
            write_properties(out, x, pr, PropsRef::Run(&run.props), None, None);
            if let (Some(idx), Some(tree), true) = (node, x.tree.as_ref(), same) {
                let mut at = x.spans[idx].open;
                let mut child = tree.nodes[idx].first_child;
                while let Some(ci) = child {
                    if tree.nodes[ci].name.is_some() {
                        out.extend_from_slice(&x.bytes[at..x.spans[ci].start]);
                        if Some(ci) != pr {
                            xml_raw(out, x, Some(ci));
                        }
                        at = x.spans[ci].end;
                    }
                    child = tree.nodes[ci].next_sibling;
                }
                out.extend_from_slice(&x.bytes[at..x.spans[idx].close]);
            } else {
                let t = xml_child(x, node, "t");
                text_start(out, x, t);
                escape_xml(out, run.text.as_bytes());
                xml_end(out, x, t, "t");
            }
            xml_end(out, x, node, "r");
            Ok(())
        }
    }
}

pub(crate) fn write_paragraph(
    out: &mut Vec<u8>,
    x: &SourceXml,
    p: &EditBlock,
    section: Option<usize>,
    section_data: Option<&[u8]>,
) -> Result<()> {
    let n = xml_locate(x, &p.opaque_xml, "p", None);
    let pr = xml_child(x, n, "pPr");
    xml_start(out, x, n, "p");
    let mut i = 0usize;
    if let (Some(node_idx), Some(pr_idx)) = (n, pr)
        && let Some(first) = p.runs.first()
        && first.kind == EditRunKind::OpaqueRun
        && first.opaque_xml == x.bytes[x.spans[node_idx].open..x.spans[pr_idx].start]
    {
        write_run(out, x, first, n)?;
        i = 1;
    }
    write_properties(out, x, pr, PropsRef::Para(&p.props), section, section_data);
    for run in &p.runs[i..] {
        write_run(out, x, run, n)?;
    }
    xml_end(out, x, n, "p");
    Ok(())
}

pub(crate) fn is_trivia_block(b: &EditBlock) -> bool {
    if b.kind != super::EditBlockKind::OpaqueBlock {
        return false;
    }
    let s = &b.opaque_xml;
    let mut i = 0usize;
    while i < s.len() {
        if s[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let end_pat: &[u8] = if s[i..].starts_with(b"<!--") {
            i += 4;
            b"-->"
        } else if s[i..].starts_with(b"<?") {
            i += 2;
            b"?>"
        } else {
            return false;
        };
        let Some(pos) = s[i..].windows(end_pat.len()).position(|w| w == end_pat) else {
            return false;
        };
        i += pos + end_pat.len();
    }
    true
}
