// SPDX-License-Identifier: MIT

//! Office Open XML (`.docx`) reader mirroring `src/docx.c`.
//!
//! Handles transitional and strict OOXML namespaces, relationships, styles with
//! `basedOn` inheritance and cycle detection, multi-level numbering lists,
//! merged tables (`gridBefore`/`gridAfter`/`gridSpan`/`hMerge`/`vMerge`),
//! embedded images (`drawing`/`pict`/`mc:AlternateContent`), hyperlinks,
//! bookmarks, footnotes, and endnotes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use exreader_core::document::{
    Chapter, Document, MAX_RESOURCE_BYTES, NodeKind, Resource, XHTML_NS, local_name,
};
use exreader_core::error::{Error, Format, Limits, Result};
use exreader_core::text::{MetadataEntry, format_number_text, resolve_path, uri_path};

use crate::archive::{has_zip_member, open_zip, read_zip_member};
use crate::xml::parse_xml_memory_tree;

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main|";
const WS: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main|";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships|";
const RS: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships|";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships|";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006|";
const GLYPH_UNDERLINE: u32 = 1;
const GLYPH_STRIKE: u32 = 2;

/// Decode a DOCX archive into a structured [`Document`].
pub fn parse_docx(data: &[u8]) -> Result<Document> {
    let doc = decode_package(data)?;
    if doc.blocks().is_empty() && doc.resources.is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    Ok(doc)
}

/// Validate the complete package and relationships even when its body
/// has no displayable content yet, as in a newly created editable file.
pub(crate) fn decode_package(data: &[u8]) -> Result<Document> {
    if data.is_empty() || data.len() as u64 > Limits::MAX_INPUT {
        return Err(if data.len() as u64 > Limits::MAX_INPUT {
            Error::limit("DOCX exceeds 128 MiB limit")
        } else {
            Error::argument("Invalid DOCX bytes")
        });
    }
    let mut zip = open_zip(data)?;
    let mut expanded = 0usize;
    let mut ctx = DocxCtx {
        out: Document::new_empty(Format::Docx),
        zip: &mut zip,
        expanded: &mut expanded,
        xml: Document::new_empty(Format::Custom),
        rels: BTreeMap::new(),
        styles_xml: None,
        styles: BTreeMap::new(),
        style_defaults: None,
        default_paragraph: None,
        default_character: None,
        numbering_xml: None,
        numbering_path: String::new(),
        abstracts: BTreeMap::new(),
        numbers: BTreeMap::new(),
        notes: Vec::new(),
        note_map: BTreeMap::new(),
        footnote_count: 0,
        endnote_count: 0,
        reference_count: 0,
        current_note: None,
        paragraph_decorations: 0,
        marker: None,
        marker_css: None,
        main_path: "word/document.xml".to_owned(),
        work: 0,
    };

    let pkg_rels = ctx.read_rels("_rels/.rels")?;
    for rel in pkg_rels.values() {
        if rel_type_matches(&rel.kind, "officeDocument") {
            let t = rel.target.strip_prefix('/').unwrap_or(&rel.target);
            if rel.external {
                return Err(Error::format("External DOCX main document unsupported"));
            }
            ctx.main_path =
                resolve_path("", t).ok_or_else(|| Error::format("Invalid DOCX main target"))?;
            break;
        }
    }

    // Optional core metadata (docProps/core.xml).
    if let Some(core_bytes) = ctx.read_member_opt("docProps/core.xml")?
        && let Ok(core_doc) = parse_xml_memory_tree(&core_bytes, "coreProperties")
    {
        extract_core_metadata(&core_doc, &mut ctx.out);
    }

    let main_bytes = ctx.read_member_req(&ctx.main_path.clone())?;
    let main_xml = parse_xml_memory_tree(&main_bytes, "document")?;
    let doc_root_el = first_elem(&main_xml);
    if !is_word(&main_xml.nodes[doc_root_el], "document") {
        return Err(Error::format("Invalid DOCX root element"));
    }
    let body_el = child_word(&main_xml, doc_root_el, "body")
        .ok_or_else(|| Error::format("DOCX missing w:body"))?;
    ctx.xml = main_xml;

    let doc_rels_path = relationship_path(&ctx.main_path)
        .ok_or_else(|| Error::limit("DOCX relationship path too long"))?;
    ctx.rels = ctx.read_rels(&doc_rels_path)?;
    ctx.load_styles()?;
    for rel in ctx.rels.values() {
        if rel_type_matches(&rel.kind, "numbering") {
            if rel.external {
                return Err(Error::format("External DOCX numbering unsupported"));
            }
            ctx.numbering_path = ctx.resolve_target(rel)?;
            break;
        }
    }

    let out_root = ctx
        .out
        .push_node(None, None, NodeKind::Document, None, None)?;
    let ch_root = ctx
        .out
        .push_node(Some(out_root), Some(0), NodeKind::Chapter, None, None)?;
    ctx.out.chapters.push(Chapter {
        id: "main".to_owned(),
        path: "document.xhtml".to_owned(),
        root: ch_root,
        resource: None,
        in_spine: true,
        linear: true,
    });
    let html = ctx.make(ch_root, NodeKind::Element, "html", None)?;
    let head = ctx.make(html, NodeKind::Element, "head", None)?;
    let title_el = ctx.make(head, NodeKind::Element, "title", None)?;
    let title_text = if ctx.out.title.is_empty() {
        "Untitled".to_owned()
    } else {
        ctx.out.title.clone()
    };
    ctx.out.push_node(
        Some(title_el),
        Some(0),
        NodeKind::Text,
        None,
        Some(title_text),
    )?;
    let out_body = ctx.make(html, NodeKind::Element, "body", None)?;

    let main_xml = std::mem::replace(&mut ctx.xml, Document::new_empty(Format::Custom));
    ctx.children(&main_xml, out_body, body_el, 0)?;
    ctx.xml = main_xml;
    ctx.append_notes(out_body, false)?;
    ctx.append_notes(out_body, true)?;

    ctx.out.finish_projection()?;
    Ok(ctx.out)
}

#[derive(Clone)]
struct Rel {
    kind: String,
    target: String,
    external: bool,
    resource: Option<usize>,
}

struct NumLevel {
    start: i32,
    restart: i32,
    legal: bool,
    format: String,
    pattern: Option<String>,
    suffix: String,
    properties: Option<usize>,
}

struct NumInstance {
    abstract_id: i32,
    node: usize,
    counter: [i32; 9],
    started: u16,
    valid: u16,
    levels: Option<Vec<NumLevel>>,
}

struct NoteEntry {
    id: i32,
    endnote: bool,
    ordinal: usize,
    first_reference: usize,
}

struct DocxCtx<'a> {
    out: Document,
    zip: &'a mut zip::ZipArchive<std::io::Cursor<&'a [u8]>>,
    expanded: &'a mut usize,
    xml: Document,
    rels: BTreeMap<String, Rel>,
    styles_xml: Option<Document>,
    styles: BTreeMap<String, usize>,
    style_defaults: Option<usize>,
    default_paragraph: Option<String>,
    default_character: Option<String>,
    numbering_xml: Option<Document>,
    numbering_path: String,
    abstracts: BTreeMap<i32, usize>,
    numbers: BTreeMap<i32, NumInstance>,
    notes: Vec<NoteEntry>,
    note_map: BTreeMap<(i32, bool), usize>,
    footnote_count: usize,
    endnote_count: usize,
    reference_count: usize,
    current_note: Option<usize>,
    paragraph_decorations: u32,
    marker: Option<String>,
    marker_css: Option<String>,
    main_path: String,
    work: usize,
}

impl DocxCtx<'_> {
    fn tick(&mut self) -> Result<()> {
        self.work += 1;
        if self.work > 20_000_000 {
            Err(Error::limit("DOCX processing work budget exceeded"))
        } else {
            Ok(())
        }
    }

    fn read_member_req(&mut self, path: &str) -> Result<Vec<u8>> {
        read_zip_member(
            self.zip,
            path,
            MAX_RESOURCE_BYTES,
            self.expanded,
            Limits::MAX_INPUT as usize,
        )
    }

    fn read_member_opt(&mut self, path: &str) -> Result<Option<Vec<u8>>> {
        if !has_zip_member(self.zip, path) {
            return Ok(None);
        }
        self.read_member_req(path).map(Some)
    }

    fn resolve_target(&self, rel: &Rel) -> Result<String> {
        let base = if rel.target.starts_with('/') {
            ""
        } else {
            &self.main_path
        };
        let target = rel.target.strip_prefix('/').unwrap_or(&rel.target);
        resolve_path(base, target).ok_or_else(|| Error::format("Invalid DOCX relationship target"))
    }

    fn read_rels(&mut self, path: &str) -> Result<BTreeMap<String, Rel>> {
        let mut map = BTreeMap::new();
        let Some(bytes) = self.read_member_opt(path)? else {
            return Ok(map);
        };
        let xml = parse_xml_memory_tree(&bytes, "Relationships")?;
        let r = first_elem(&xml);
        if xml.nodes[r].name.as_deref() != Some(&format!("{REL_NS}Relationships")) {
            return Err(Error::format("Invalid DOCX relationship namespace"));
        }
        let wanted = format!("{REL_NS}Relationship");
        for node in &xml.nodes {
            if node.name.as_deref() != Some(wanted.as_str()) {
                continue;
            }
            if map.len() >= 10_000 {
                return Err(Error::limit("DOCX relationships exceed limit"));
            }
            let id = node
                .attribute("Id")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::format("Invalid DOCX relationship"))?;
            let rel_type = node
                .attribute("Type")
                .ok_or_else(|| Error::format("Invalid DOCX relationship"))?;
            let target = node
                .attribute("Target")
                .ok_or_else(|| Error::format("Invalid DOCX relationship"))?;
            let external = node.attribute("TargetMode") == Some("External");
            if map
                .insert(
                    id.to_owned(),
                    Rel {
                        kind: rel_type.to_owned(),
                        target: target.to_owned(),
                        external,
                        resource: None,
                    },
                )
                .is_some()
            {
                return Err(Error::format("Duplicate DOCX relationship ID"));
            }
        }
        Ok(map)
    }

    fn load_styles(&mut self) -> Result<()> {
        let target_path = self
            .rels
            .values()
            .find(|r| rel_type_matches(&r.kind, "styles"))
            .cloned();
        let Some(rel) = target_path else {
            return Ok(());
        };
        if rel.external {
            return Err(Error::format("Invalid DOCX styles target"));
        }
        let path = self.resolve_target(&rel)?;
        let bytes = self.read_member_req(&path)?;
        let xml = parse_xml_memory_tree(&bytes, "styles")?;
        let r = first_elem(&xml);
        if !is_word(&xml.nodes[r], "styles") {
            return Err(Error::format("Invalid DOCX styles root"));
        }
        for (i, node) in xml.nodes.iter().enumerate() {
            if is_word(node, "style") {
                if self.styles.len() >= 10_000 {
                    return Err(Error::limit("DOCX styles limit exceeded"));
                }
                let id = w_attr(node, "styleId")
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::format("Invalid DOCX styleId"))?;
                if self.styles.insert(id.to_owned(), i).is_some() {
                    return Err(Error::format("Duplicate DOCX styleId"));
                }
                if w_attr(node, "default").is_some_and(is_on) {
                    match w_attr(node, "type") {
                        Some("paragraph") => self.default_paragraph = Some(id.to_owned()),
                        Some("character") => self.default_character = Some(id.to_owned()),
                        _ => {}
                    }
                }
            }
        }
        self.style_defaults = child_word(&xml, r, "docDefaults");
        self.styles_xml = Some(xml);
        Ok(())
    }

    fn make(
        &mut self,
        parent: usize,
        kind: NodeKind,
        tag: &str,
        text: Option<String>,
    ) -> Result<usize> {
        self.out.push_node(
            Some(parent),
            Some(0),
            kind,
            Some(format!("{XHTML_NS}{tag}")),
            text,
        )
    }

    fn make_text(&mut self, parent: usize, text: String) -> Result<usize> {
        self.out
            .push_node(Some(parent), Some(0), NodeKind::Text, None, Some(text))
    }

    fn style_css(
        &mut self,
        id: &str,
        css: &mut String,
        heading: &mut u8,
        depth: usize,
    ) -> Result<()> {
        if depth > 64 {
            return Err(Error::format("Cyclic or excessive DOCX style inheritance"));
        }
        let Some(&node_idx) = self.styles.get(id) else {
            return Ok(());
        };
        let base = self
            .styles_xml
            .as_ref()
            .and_then(|sd| w_child_val(sd, node_idx, "basedOn").map(str::to_owned));
        if let Some(base_id) = base {
            self.style_css(&base_id, css, heading, depth + 1)?;
        }
        let styles_doc = self.styles_xml.take();
        let res = if let Some(sd) = &styles_doc {
            let r1 = match child_word(sd, node_idx, "pPr") {
                Some(p) => self.properties(sd, p, css, heading),
                None => Ok(()),
            };
            r1.and_then(|()| match child_word(sd, node_idx, "rPr") {
                Some(r) => self.properties(sd, r, css, heading),
                None => Ok(()),
            })
        } else {
            Ok(())
        };
        self.styles_xml = styles_doc;
        res
    }

    fn decoration_style(&mut self, id: &str, flags: &mut u32, depth: usize) -> Result<()> {
        if depth > 64 {
            return Err(Error::format("Cyclic or excessive DOCX style inheritance"));
        }
        let Some(&node_idx) = self.styles.get(id) else {
            return Ok(());
        };
        let base = self
            .styles_xml
            .as_ref()
            .and_then(|sd| w_child_val(sd, node_idx, "basedOn").map(str::to_owned));
        if let Some(base_id) = base {
            self.decoration_style(&base_id, flags, depth + 1)?;
        }
        let sd_opt = self.styles_xml.take();
        let res = if let Some(sd) = &sd_opt {
            let r1 = match child_word(sd, node_idx, "pPr") {
                Some(p) => self.word_decorations(sd, p, flags),
                None => Ok(()),
            };
            r1.and_then(|()| match child_word(sd, node_idx, "rPr") {
                Some(r) => self.word_decorations(sd, r, flags),
                None => Ok(()),
            })
        } else {
            Ok(())
        };
        self.styles_xml = sd_opt;
        res
    }

    fn properties(
        &mut self,
        d: &Document,
        node: usize,
        css: &mut String,
        heading: &mut u8,
    ) -> Result<()> {
        let mut child = d.nodes[node].first_child;
        while let Some(ci) = child {
            self.tick()?;
            let v = &d.nodes[ci];
            let s = w_attr(v, "val");
            if is_word(v, "b") {
                css.push_str(if is_on_opt(s) {
                    "font-weight:bold;"
                } else {
                    "font-weight:normal;"
                });
            } else if is_word(v, "i") {
                css.push_str(if is_on_opt(s) {
                    "font-style:italic;"
                } else {
                    "font-style:normal;"
                });
            } else if is_word(v, "sz") {
                push_scaled_px(css, "font-size", s, 2.0 / 3.0);
            } else if is_word(v, "color") {
                push_hex_color(css, "color", s);
            } else if is_word(v, "shd") {
                push_hex_color(css, "background-color", w_attr(v, "fill"));
            } else if is_word(v, "rFonts") {
                if let Some(font) = w_attr(v, "ascii")
                    .or_else(|| w_attr(v, "hAnsi"))
                    .or_else(|| w_attr(v, "eastAsia"))
                    && !font.is_empty()
                {
                    css.push_str("font-family:\"");
                    for ch in font.chars() {
                        if ch == '"' || ch == '\\' {
                            css.push('\\');
                        }
                        if (ch as u32) < 32 {
                            css.push(' ');
                        } else {
                            css.push(ch);
                        }
                    }
                    css.push_str("\";");
                }
            } else if is_word(v, "jc")
                && let Some(jc) = s
            {
                let mapped = if jc == "both" { "justify" } else { jc };
                if matches!(
                    mapped,
                    "left" | "right" | "center" | "justify" | "start" | "end"
                ) {
                    css.push_str("text-align:");
                    css.push_str(mapped);
                    css.push(';');
                }
            } else if is_word(v, "bidi") {
                css.push_str(if is_on_opt(s) {
                    "direction:rtl;"
                } else {
                    "direction:ltr;"
                });
            } else if is_word(v, "pageBreakBefore") {
                css.push_str(if is_on_opt(s) {
                    "break-before:page;"
                } else {
                    "break-before:auto;"
                });
            } else if is_word(v, "outlineLvl") {
                if let Some(h) = parse_word_int(s)
                    && (0..6).contains(&h)
                {
                    *heading = (h + 1) as u8;
                }
            } else if is_word(v, "spacing") {
                push_scaled_px(css, "margin-top", w_attr(v, "before"), 1.0 / 15.0);
                push_scaled_px(css, "margin-bottom", w_attr(v, "after"), 1.0 / 15.0);
                if let Some(line) = parse_word_int(w_attr(v, "line"))
                    && line > 0
                {
                    let rule = w_attr(v, "lineRule");
                    let px = rule.is_some_and(|r| r != "auto");
                    if px {
                        let _ = write!(css, "line-height:{:.4}px;", f64::from(line) / 15.0);
                    } else {
                        let _ = write!(css, "line-height:{:.4};", f64::from(line) / 240.0);
                    }
                }
            } else if is_word(v, "ind") {
                push_scaled_px(css, "margin-left", w_attr(v, "left"), 1.0 / 15.0);
                push_scaled_px(css, "margin-right", w_attr(v, "right"), 1.0 / 15.0);
                push_scaled_px(css, "text-indent", w_attr(v, "firstLine"), 1.0 / 15.0);
                push_scaled_px(css, "text-indent", w_attr(v, "hanging"), -1.0 / 15.0);
            }
            if is_word(v, "rPr") {
                self.properties(d, ci, css, heading)?;
            }
            child = v.next_sibling;
        }
        Ok(())
    }

    fn word_decorations(&mut self, d: &Document, props: usize, flags: &mut u32) -> Result<()> {
        let mut child = d.nodes[props].first_child;
        while let Some(ci) = child {
            self.tick()?;
            let v = &d.nodes[ci];
            let s = w_attr(v, "val");
            if is_word(v, "u") {
                if is_on_opt(s) && s != Some("none") {
                    *flags |= GLYPH_UNDERLINE;
                } else {
                    *flags &= !GLYPH_UNDERLINE;
                }
            } else if is_word(v, "strike") || is_word(v, "dstrike") {
                if is_on_opt(s) {
                    *flags |= GLYPH_STRIKE;
                } else {
                    *flags &= !GLYPH_STRIKE;
                }
            } else if is_word(v, "rPr") {
                self.word_decorations(d, ci, flags)?;
            }
            child = v.next_sibling;
        }
        Ok(())
    }

    fn ensure_numbering(&mut self) -> Result<()> {
        if self.numbering_xml.is_some() {
            return Ok(());
        }
        if self.numbering_path.is_empty() {
            return Err(Error::format("DOCX numbering relationship is missing"));
        }
        let path = self.numbering_path.clone();
        let bytes = self.read_member_req(&path)?;
        let num_doc = parse_xml_memory_tree(&bytes, "numbering")?;
        let r = first_elem(&num_doc);
        if !is_word(&num_doc.nodes[r], "numbering") {
            return Err(Error::format("Invalid DOCX numbering root"));
        }
        let mut child = num_doc.nodes[r].first_child;
        while let Some(ci) = child {
            let v = &num_doc.nodes[ci];
            if is_word(v, "abstractNum") {
                let id = parse_word_int(w_attr(v, "abstractNumId"))
                    .filter(|&n| n >= 0)
                    .ok_or_else(|| Error::format("Invalid DOCX abstractNumId"))?;
                if self.abstracts.len() >= 10_000 || self.abstracts.insert(id, ci).is_some() {
                    return Err(Error::format("Invalid or duplicate DOCX abstractNumId"));
                }
            } else if is_word(v, "num") {
                let id = parse_word_int(w_attr(v, "numId"))
                    .filter(|&n| n > 0)
                    .ok_or_else(|| Error::format("Invalid DOCX numId"))?;
                let abs_id = parse_word_int(w_child_val(&num_doc, ci, "abstractNumId"))
                    .filter(|&n| n >= 0)
                    .ok_or_else(|| Error::format("Invalid DOCX abstractNumId ref"))?;
                if self.numbers.len() >= 10_000
                    || self
                        .numbers
                        .insert(
                            id,
                            NumInstance {
                                abstract_id: abs_id,
                                node: ci,
                                counter: [0; 9],
                                started: 0,
                                valid: 0,
                                levels: None,
                            },
                        )
                        .is_some()
                {
                    return Err(Error::format("Invalid or duplicate DOCX numId"));
                }
            }
            child = v.next_sibling;
        }
        self.numbering_xml = Some(num_doc);
        Ok(())
    }

    fn prepare_number(&mut self, id: i32) -> Result<()> {
        self.ensure_numbering()?;
        if self
            .numbers
            .get(&id)
            .is_some_and(|inst| inst.levels.is_some())
        {
            return Ok(());
        }
        let (abs_id, inst_node) = {
            let inst = self
                .numbers
                .get(&id)
                .ok_or_else(|| Error::format("DOCX numbering instance is missing"))?;
            (inst.abstract_id, inst.node)
        };
        let mut abs_node = *self
            .abstracts
            .get(&abs_id)
            .ok_or_else(|| Error::format("DOCX numbering definition is missing"))?;
        let num_doc = self
            .numbering_xml
            .take()
            .ok_or_else(|| Error::format("DOCX numbering missing"))?;
        let res = (|| {
            // Follow numStyleLink chains (up to 8 hops).
            for _ in 0..8 {
                let Some(link) = w_child_val(&num_doc, abs_node, "numStyleLink").map(str::to_owned)
                else {
                    break;
                };
                let mut linked_num = 0i32;
                let mut linked_lvl = 0i32;
                self.number_style(&link, &mut linked_num, &mut linked_lvl, 0)?;
                if linked_num <= 0 {
                    return Err(Error::format("Invalid DOCX numStyleLink target"));
                }
                let linked_abs = self
                    .numbers
                    .get(&linked_num)
                    .ok_or_else(|| Error::format("Missing numStyleLink instance"))?
                    .abstract_id;
                abs_node = *self
                    .abstracts
                    .get(&linked_abs)
                    .ok_or_else(|| Error::format("Missing numStyleLink abstractNum"))?;
            }
            let mut levels: Vec<NumLevel> = (0..9)
                .map(|i| NumLevel {
                    start: 1,
                    restart: i - 1,
                    legal: false,
                    format: "decimal".to_owned(),
                    pattern: None,
                    suffix: "tab".to_owned(),
                    properties: None,
                })
                .collect();
            let mut valid = 0u16;
            let mut child = num_doc.nodes[abs_node].first_child;
            while let Some(ci) = child {
                self.tick()?;
                let v = &num_doc.nodes[ci];
                if is_word(v, "lvl") {
                    let ilvl = parse_word_int(w_attr(v, "ilvl"))
                        .filter(|&n| (0..=8).contains(&n))
                        .ok_or_else(|| Error::format("Invalid DOCX ilvl"))?
                        as usize;
                    if (valid & (1u16 << ilvl)) != 0 {
                        return Err(Error::format("Duplicate DOCX ilvl"));
                    }
                    let mut lv = read_level(&num_doc, ci, i32::try_from(ilvl).unwrap_or(0))?;
                    lv.properties = child_word(&num_doc, ci, "rPr");
                    levels[ilvl] = lv;
                    valid |= 1u16 << ilvl;
                }
                child = v.next_sibling;
            }
            let mut seen_ov = 0u16;
            let mut child = num_doc.nodes[inst_node].first_child;
            while let Some(ci) = child {
                let v = &num_doc.nodes[ci];
                if is_word(v, "lvlOverride") {
                    let ilvl = parse_word_int(w_attr(v, "ilvl"))
                        .filter(|&n| (0..=8).contains(&n))
                        .ok_or_else(|| Error::format("Invalid DOCX lvlOverride ilvl"))?
                        as usize;
                    if (seen_ov & (1u16 << ilvl)) != 0 {
                        return Err(Error::format("Duplicate DOCX lvlOverride"));
                    }
                    seen_ov |= 1u16 << ilvl;
                    if let Some(def) = child_word(&num_doc, ci, "lvl") {
                        let mut lv = read_level(&num_doc, def, i32::try_from(ilvl).unwrap_or(0))?;
                        lv.properties = child_word(&num_doc, def, "rPr");
                        levels[ilvl] = lv;
                        valid |= 1u16 << ilvl;
                    }
                    if let Some(so) = w_child_val(&num_doc, ci, "startOverride") {
                        let start = parse_word_int(Some(so))
                            .ok_or_else(|| Error::format("Invalid DOCX startOverride"))?;
                        levels[ilvl].start = start;
                    }
                }
                child = v.next_sibling;
            }
            if let Some(inst) = self.numbers.get_mut(&id) {
                inst.levels = Some(levels);
                inst.valid = valid;
            }
            Ok(())
        })();
        self.numbering_xml = Some(num_doc);
        res
    }

    fn number_style(&mut self, id: &str, num: &mut i32, lvl: &mut i32, depth: usize) -> Result<()> {
        if depth > 64 {
            return Err(Error::format("Cyclic DOCX style inheritance"));
        }
        self.tick()?;
        let Some(&node_idx) = self.styles.get(id) else {
            return Ok(());
        };
        let base = self
            .styles_xml
            .as_ref()
            .and_then(|sd| w_child_val(sd, node_idx, "basedOn").map(str::to_owned));
        if let Some(base_id) = base {
            self.number_style(&base_id, num, lvl, depth + 1)?;
        }
        if let Some(sd) = &self.styles_xml
            && let Some(ppr) = child_word(sd, node_idx, "pPr")
        {
            number_props(sd, ppr, num, lvl)?;
        }
        Ok(())
    }

    fn paragraph_number(&mut self, d: &Document, node: usize) -> Result<(i32, usize)> {
        let mut id = 0i32;
        let mut level = 0i32;
        if !is_word(&d.nodes[node], "p") {
            return Ok((0, 0));
        }
        let ppr = child_word(d, node, "pPr");
        let style = ppr
            .and_then(|p| w_child_val(d, p, "pStyle"))
            .or(self.default_paragraph.as_deref())
            .map(str::to_owned);
        if let Some(sid) = style {
            self.number_style(&sid, &mut id, &mut level, 0)?;
        }
        if let Some(p) = ppr {
            number_props(d, p, &mut id, &mut level)?;
        }
        Ok((id, level as usize))
    }

    fn number_label(&mut self, id: i32, level: usize) -> Result<(String, String)> {
        let mut text = String::new();
        let mut css = String::new();
        let props_node = {
            let inst = self
                .numbers
                .get_mut(&id)
                .ok_or_else(|| Error::format("Missing DOCX numbering instance"))?;
            if (inst.valid & (1u16 << level)) == 0 {
                return Err(Error::format("DOCX numbering level missing"));
            }
            let levels = inst
                .levels
                .as_ref()
                .ok_or_else(|| Error::format("DOCX numbering levels missing"))?;
            if (inst.started & (1u16 << level)) != 0 {
                inst.counter[level] = inst.counter[level].saturating_add(1);
            } else {
                inst.counter[level] = levels[level].start;
                inst.started |= 1u16 << level;
            }
            for (i, item) in levels.iter().enumerate().take(9).skip(level + 1) {
                if item.restart >= i32::try_from(level).unwrap_or(0) {
                    inst.started &= !(1u16 << i);
                }
            }
            let def = &levels[level];
            if def.format == "none" {
                return Ok((String::new(), String::new()));
            }
            if let Some(pat) = &def.pattern {
                if pat.len() > 4096 {
                    return Err(Error::limit("DOCX lvlText exceeds limit"));
                }
                let bytes = pat.as_bytes();
                let mut i = 0usize;
                while i < bytes.len() {
                    if bytes[i] == b'%'
                        && i + 1 < bytes.len()
                        && (b'1'..=b'9').contains(&bytes[i + 1])
                    {
                        let r = (bytes[i + 1] - b'1') as usize;
                        if (inst.valid & (1u16 << r)) == 0 {
                            return Err(Error::format("DOCX lvlText references missing level"));
                        }
                        let rdef = &levels[r];
                        let val = if (inst.started & (1u16 << r)) != 0 {
                            inst.counter[r]
                        } else {
                            rdef.start
                        };
                        let fmt = if def.legal { "decimal" } else { &rdef.format };
                        text.push_str(&format_number_text(val, fmt)?);
                        i += 2;
                    } else {
                        let ch = pat[i..].chars().next().unwrap_or(' ');
                        text.push(ch);
                        i += ch.len_utf8();
                    }
                }
            } else if def.format == "bullet" {
                text.push('\u{2022}');
            } else {
                text.push_str(&format_number_text(inst.counter[level], &def.format)?);
                text.push('.');
            }
            if !text.is_empty() && def.suffix != "nothing" {
                text.push(if def.suffix == "space" { ' ' } else { '\t' });
            }
            def.properties
        };
        if let Some(pnode) = props_node
            && let Some(num_doc) = self.numbering_xml.take()
        {
            let mut dummy = 0u8;
            let res = self.properties(&num_doc, pnode, &mut css, &mut dummy);
            self.numbering_xml = Some(num_doc);
            res?;
        }
        Ok((text, css))
    }

    fn children(&mut self, d: &Document, parent: usize, source: usize, depth: usize) -> Result<()> {
        let mut stack: [(usize, Option<usize>, i32); 9] = [(0, None, 0); 9];
        let mut active = 0usize;
        let mut child = d.nodes[source].first_child;
        while let Some(ci) = child {
            let (id, level) = self.paragraph_number(d, ci)?;
            let mut dest = parent;
            if id != 0 {
                self.prepare_number(id)?;
                let (label, css) = self.number_label(id, level)?;
                for k in 0..=level {
                    let (ordered, start_val) = {
                        let inst = self
                            .numbers
                            .get(&id)
                            .ok_or_else(|| Error::format("Missing DOCX numbering instance"))?;
                        let lv = &inst
                            .levels
                            .as_ref()
                            .ok_or_else(|| Error::format("Missing levels"))?[k];
                        let ord = lv.format != "bullet" && lv.format != "none";
                        let st = if (inst.started & (1u16 << k)) != 0 {
                            inst.counter[k]
                        } else {
                            lv.start
                        };
                        (ord, st)
                    };
                    if k >= active || stack[k].2 != id {
                        let owner = if k > 0 {
                            stack[k - 1].1.unwrap_or(parent)
                        } else {
                            parent
                        };
                        let list = self.make(
                            owner,
                            NodeKind::List,
                            if ordered { "ol" } else { "ul" },
                            None,
                        )?;
                        self.out.nodes[list].set_attribute("style", "list-style-type:none")?;
                        if ordered {
                            self.out.nodes[list].set_attribute("start", start_val.to_string())?;
                        }
                        stack[k] = (list, None, id);
                        active = k + 1;
                    }
                    if k < level && stack[k].1.is_none() {
                        let li = self.make(stack[k].0, NodeKind::ListItem, "li", None)?;
                        stack[k].1 = Some(li);
                    }
                }
                let li = self.make(stack[level].0, NodeKind::ListItem, "li", None)?;
                stack[level].1 = Some(li);
                active = level + 1;
                dest = li;
                self.marker = (!label.is_empty()).then_some(label);
                self.marker_css = (!css.is_empty()).then_some(css);
            } else {
                active = 0;
            }
            self.content(d, dest, ci, depth)?;
            self.marker = None;
            self.marker_css = None;
            child = d.nodes[ci].next_sibling;
        }
        Ok(())
    }

    fn content(&mut self, d: &Document, parent: usize, source: usize, depth: usize) -> Result<()> {
        if depth > 250 {
            return Err(Error::limit("DOCX nesting depth exceeded"));
        }
        if let Some(alt) = alternate_content(d, source) {
            return self.content(d, parent, alt, depth + 1);
        }
        let v = &d.nodes[source];
        if v.kind == NodeKind::Text {
            return Ok(());
        }
        if is_word(v, "pPr")
            || is_word(v, "rPr")
            || is_word(v, "tcPr")
            || is_word(v, "trPr")
            || is_word(v, "tblPr")
            || is_word(v, "sectPr")
            || is_word(v, "del")
            || is_word(v, "instrText")
        {
            return Ok(());
        }
        if is_word(v, "footnoteReference") || is_word(v, "endnoteReference") {
            return self.note_reference(parent, v, is_word(v, "endnoteReference"), false);
        }
        if is_word(v, "footnoteRef") || is_word(v, "endnoteRef") {
            return self.note_reference(parent, v, is_word(v, "endnoteRef"), true);
        }
        if is_word(v, "tbl") {
            return self.table(d, parent, source, depth + 1);
        }
        if is_word(v, "drawing") || is_word(v, "pict") {
            return self.drawing(d, parent, source, depth + 1);
        }
        if is_word(v, "t") {
            let mut c = v.first_child;
            while let Some(ci) = c {
                if d.nodes[ci].kind == NodeKind::Text {
                    self.make_text(parent, d.nodes[ci].text.clone().unwrap_or_default())?;
                }
                c = d.nodes[ci].next_sibling;
            }
            return Ok(());
        }
        if is_word(v, "tab") {
            self.make_text(parent, "\t".to_owned())?;
            return Ok(());
        }
        if is_word(v, "br") || is_word(v, "cr") {
            let page = w_attr(v, "type") == Some("page");
            let node = self.make(
                parent,
                if page {
                    NodeKind::Section
                } else {
                    NodeKind::Break
                },
                if page { "div" } else { "br" },
                None,
            )?;
            if page {
                self.out.nodes[node].set_attribute("style", "break-before:page")?;
            }
            return Ok(());
        }
        let saved_dec = self.paragraph_decorations;
        let mut at = parent;
        if is_word(v, "p") || is_word(v, "r") {
            let is_p = is_word(v, "p");
            let mut css = String::new();
            let mut heading = 0u8;
            let mut dec = if is_p { 0 } else { self.paragraph_decorations };
            let props = child_word(d, source, if is_p { "pPr" } else { "rPr" });
            if is_p && let Some(defaults) = self.style_defaults {
                let sd_opt = self.styles_xml.take();
                if let Some(sd) = &sd_opt {
                    if let Some(pd) = child_word(sd, defaults, "pPrDefault")
                        && let Some(pp) = child_word(sd, pd, "pPr")
                    {
                        self.properties(sd, pp, &mut css, &mut heading)?;
                    }
                    if let Some(rd) = child_word(sd, defaults, "rPrDefault")
                        && let Some(rp) = child_word(sd, rd, "rPr")
                    {
                        self.properties(sd, rp, &mut css, &mut heading)?;
                        self.word_decorations(sd, rp, &mut dec)?;
                    }
                }
                self.styles_xml = sd_opt;
            }
            let style_id = props
                .and_then(|p| w_child_val(d, p, if is_p { "pStyle" } else { "rStyle" }))
                .or(if is_p {
                    self.default_paragraph.as_deref()
                } else {
                    self.default_character.as_deref()
                })
                .map(str::to_owned);
            if let Some(sid) = &style_id {
                self.style_css(sid, &mut css, &mut heading, 0)?;
                self.decoration_style(sid, &mut dec, 0)?;
                if is_p
                    && heading == 0
                    && let Some(rest) = sid.strip_prefix("Heading")
                    && rest.len() == 1
                    && (b'1'..=b'6').contains(&rest.as_bytes()[0])
                {
                    heading = rest.as_bytes()[0] - b'0';
                }
            }
            if let Some(p) = props {
                self.properties(d, p, &mut css, &mut heading)?;
                self.word_decorations(d, p, &mut dec)?;
            }
            if is_p {
                self.paragraph_decorations = dec;
                let tag = if heading > 0 {
                    format!("h{heading}")
                } else {
                    "p".to_owned()
                };
                at = self.make(
                    parent,
                    if heading > 0 {
                        NodeKind::Heading
                    } else {
                        NodeKind::Paragraph
                    },
                    &tag,
                    None,
                )?;
            } else {
                at = self.make(parent, NodeKind::Element, "span", None)?;
            }
            if !css.is_empty() {
                self.out.nodes[at].set_attribute("style", css)?;
            }
            if is_p && let Some(marker) = self.marker.take() {
                let mnode = self.make(at, NodeKind::Element, "span", None)?;
                self.out.nodes[mnode].set_attribute("role", "presentation")?;
                self.out.nodes[mnode].set_attribute("aria-hidden", "true")?;
                if let Some(mcss) = self.marker_css.take() {
                    self.out.nodes[mnode].set_attribute("style", mcss)?;
                }
                self.make_text(mnode, marker)?;
            }
            if !is_p && (dec & GLYPH_UNDERLINE) != 0 {
                at = self.make(at, NodeKind::Element, "u", None)?;
            }
            if !is_p && (dec & GLYPH_STRIKE) != 0 {
                at = self.make(at, NodeKind::Element, "s", None)?;
            }
        } else if is_word(v, "hyperlink") {
            at = self.make(parent, NodeKind::Link, "a", None)?;
            let rid = r_attr(v, "id");
            let anchor = w_attr(v, "anchor");
            let mut href = String::new();
            if let Some(id) = rid {
                let rel = self
                    .rels
                    .get(id)
                    .filter(|r| rel_type_matches(&r.kind, "hyperlink"))
                    .cloned()
                    .ok_or_else(|| Error::format("DOCX hyperlink relationship missing"))?;
                if rel.external {
                    href.push_str(&rel.target);
                } else {
                    let path = self.resolve_target(&rel)?;
                    let display = if path == self.main_path {
                        "document.xhtml"
                    } else {
                        &path
                    };
                    href.push_str(&uri_path(display));
                    if let Some((_, frag)) = rel.target.split_once('#')
                        && anchor.is_none()
                    {
                        href.push_str("#bookmark-");
                        href.push_str(frag);
                    }
                }
            }
            if let Some(anc) = anchor {
                href.push_str("#bookmark-");
                href.push_str(&uri_path(anc));
            }
            if !href.is_empty() {
                self.out.nodes[at].set_attribute("href", href)?;
            }
        } else if is_word(v, "bookmarkStart")
            && let Some(name) = w_attr(v, "name")
        {
            at = self.make(parent, NodeKind::Element, "span", None)?;
            self.out.nodes[at].set_attribute("id", format!("bookmark-{name}"))?;
        }
        let res = self.children(d, at, source, depth + 1);
        self.paragraph_decorations = saved_dec;
        res
    }

    fn drawing(&mut self, d: &Document, parent: usize, source: usize, depth: usize) -> Result<()> {
        if depth > 250 {
            return Err(Error::limit("DOCX drawing depth exceeded"));
        }
        let mut width = 0.0f64;
        let mut height = 0.0f64;
        // Scan subtree for wp:extent.
        let mut end = d.nodes[source].next_sibling;
        let mut anc = d.nodes[source].parent;
        while end.is_none()
            && let Some(a) = anc
        {
            end = d.nodes[a].next_sibling;
            anc = d.nodes[a].parent;
        }
        let stop = end.unwrap_or(d.nodes.len());
        for i in (source + 1)..stop {
            if d.nodes[i].name.as_deref().map(local_name) == Some("extent")
                && let (Some(cx), Some(cy)) = (
                    parse_word_int(d.nodes[i].attribute("cx")),
                    parse_word_int(d.nodes[i].attribute("cy")),
                )
            {
                width = f64::from(cx) / 9525.0;
                height = f64::from(cy) / 9525.0;
                break;
            }
        }
        self.drawing_images(d, parent, source, width, height, depth)
    }

    fn drawing_images(
        &mut self,
        d: &Document,
        parent: usize,
        source: usize,
        width: f64,
        height: f64,
        depth: usize,
    ) -> Result<()> {
        if depth > 250 {
            return Err(Error::limit("DOCX drawing depth exceeded"));
        }
        self.tick()?;
        let v = &d.nodes[source];
        let local = v.name.as_deref().map_or("", local_name);
        if local == "blip" || local == "imagedata" {
            return self.emit_image(parent, v, width, height);
        }
        if let Some(alt) = alternate_content(d, source) {
            return self.drawing_images(d, parent, alt, width, height, depth + 1);
        }
        let mut child = v.first_child;
        while let Some(ci) = child {
            self.drawing_images(d, parent, ci, width, height, depth + 1)?;
            child = d.nodes[ci].next_sibling;
        }
        Ok(())
    }

    fn emit_image(
        &mut self,
        parent: usize,
        blip: &exreader_core::document::DocNode,
        width: f64,
        height: f64,
    ) -> Result<()> {
        let Some(id) = r_attr(blip, "embed")
            .or_else(|| r_attr(blip, "link"))
            .or_else(|| r_attr(blip, "id"))
        else {
            return Ok(());
        };
        let Some(rel) = self.rels.get(id).cloned() else {
            return Err(Error::format("DOCX image relationship is missing"));
        };
        if !rel_type_matches(&rel.kind, "image") {
            return Err(Error::format("DOCX image relationship is missing"));
        }
        let src = if rel.external {
            rel.target
        } else if let Some(ri) = rel.resource {
            uri_path(&self.out.resources[ri].path)
        } else {
            let path = self.resolve_target(&rel)?;
            let ri = if let Some(existing) = self.out.resources.iter().position(|r| r.path == path)
            {
                existing
            } else {
                let bytes = self.read_member_req(&path)?;
                if self.out.resources.len() >= 9996 {
                    return Err(Error::limit("DOCX resource limit exceeded"));
                }
                let media = image_mime_for_path(&path);
                let idx = self.out.resources.len();
                self.out.resources.push(Resource {
                    id: format!("image-{idx}"),
                    path: path.clone(),
                    media_type: media.to_owned(),
                    properties: String::new(),
                    data: Some(bytes),
                });
                idx
            };
            if let Some(entry) = self.rels.get_mut(id) {
                entry.resource = Some(ri);
            }
            uri_path(&self.out.resources[ri].path)
        };
        let img = self.make(parent, NodeKind::Image, "img", None)?;
        self.out.nodes[img].set_attribute("src", src)?;
        if width > 0.0 && height > 0.0 {
            self.out.nodes[img].set_attribute("width", format!("{width:.4}"))?;
            self.out.nodes[img].set_attribute("height", format!("{height:.4}"))?;
        }
        Ok(())
    }

    fn note_reference(
        &mut self,
        parent: usize,
        v: &exreader_core::document::DocNode,
        endnote: bool,
        backlink: bool,
    ) -> Result<()> {
        let idx = if backlink {
            self.current_note
                .ok_or_else(|| Error::format("Unexpected DOCX note backlink"))?
        } else {
            if self.current_note.is_some() {
                return Err(Error::format("Nested DOCX note reference"));
            }
            let src_id = parse_word_int(w_attr(v, "id"))
                .filter(|&n| n >= 0)
                .ok_or_else(|| Error::format("Invalid DOCX note reference id"))?;
            if let Some(&existing) = self.note_map.get(&(src_id, endnote)) {
                existing
            } else {
                if self.notes.len() >= 10_000 {
                    return Err(Error::limit("DOCX note limit exceeded"));
                }
                let ord = if endnote {
                    self.endnote_count += 1;
                    self.endnote_count
                } else {
                    self.footnote_count += 1;
                    self.footnote_count
                };
                let new_idx = self.notes.len();
                self.notes.push(NoteEntry {
                    id: src_id,
                    endnote,
                    ordinal: ord,
                    first_reference: self.reference_count,
                });
                self.note_map.insert((src_id, endnote), new_idx);
                new_idx
            }
        };
        let (kind_str, entry_id, first_ref, label) = {
            let entry = &self.notes[idx];
            (
                if entry.endnote { "endnote" } else { "footnote" },
                entry.id,
                entry.first_reference,
                entry.ordinal.to_string(),
            )
        };
        let a = self.make(parent, NodeKind::Link, "a", None)?;
        if backlink {
            let href = format!("#noteref-{kind_str}-{entry_id}-{first_ref}");
            self.out.nodes[a].set_attribute("href", href)?;
            self.out.nodes[a].set_attribute("role", "doc-backlink")?;
        } else {
            let id = format!("noteref-{kind_str}-{entry_id}-{}", self.reference_count);
            self.reference_count += 1;
            let href = format!("#{kind_str}-{entry_id}");
            self.out.nodes[a].set_attribute("id", id)?;
            self.out.nodes[a].set_attribute("href", href)?;
            self.out.nodes[a].set_attribute("role", "doc-noteref")?;
        }
        self.make_text(a, label)?;
        Ok(())
    }

    fn table(&mut self, d: &Document, parent: usize, source: usize, depth: usize) -> Result<()> {
        let tbl = self.make(parent, NodeKind::Table, "table", None)?;
        let mut owner: [Option<usize>; 256] = [None; 256];
        let mut span: [usize; 256] = [0; 256];
        let mut rows: [usize; 256] = [0; 256];
        let mut row = d.nodes[source].first_child;
        while let Some(ri) = row {
            if is_word(&d.nodes[ri], "tr") {
                let tr = self.make(tbl, NodeKind::Row, "tr", None)?;
                let mut touched = [false; 256];
                let before =
                    match child_word(d, ri, "trPr").and_then(|p| w_child_val(d, p, "gridBefore")) {
                        Some(s) => parse_word_int(Some(s))
                            .filter(|&n| (0..=256).contains(&n))
                            .ok_or_else(|| Error::format("Invalid DOCX table gridBefore"))?
                            as usize,
                        None => 0,
                    };
                self.emit_gap(tr, before)?;
                let mut col = before;
                let mut cell = d.nodes[ri].first_child;
                while let Some(ci) = cell {
                    let mut next_cell = d.nodes[ci].next_sibling;
                    if is_word(&d.nodes[ci], "tc") {
                        let tc_pr = child_word(d, ci, "tcPr");
                        let mut cols = match tc_pr.and_then(|p| w_child_val(d, p, "gridSpan")) {
                            Some(s) => parse_word_int(Some(s))
                                .filter(|&n| n >= 1)
                                .ok_or_else(|| Error::format("Invalid DOCX gridSpan"))?
                                as usize,
                            None => 1,
                        };
                        let hmerge = tc_pr.and_then(|p| child_word(d, p, "hMerge"));
                        if let Some(hm) = hmerge
                            && cols == 1
                        {
                            let hval = w_attr(&d.nodes[hm], "val");
                            if hval != Some("restart") {
                                return Err(Error::format("Invalid DOCX table merge"));
                            }
                            while let Some(k) = next_cell {
                                if is_word(&d.nodes[k], "tc") {
                                    let nhm = child_word(d, k, "tcPr")
                                        .and_then(|p| child_word(d, p, "hMerge"));
                                    if let Some(nh) = nhm
                                        && matches!(
                                            w_attr(&d.nodes[nh], "val"),
                                            None | Some("continue")
                                        )
                                    {
                                        cols += 1;
                                        next_cell = d.nodes[k].next_sibling;
                                        continue;
                                    }
                                    break;
                                }
                                next_cell = d.nodes[k].next_sibling;
                            }
                        }
                        if cols > 256 || col + cols > 256 {
                            return Err(Error::limit("DOCX table column limit exceeded"));
                        }
                        let vmerge = tc_pr.and_then(|p| child_word(d, p, "vMerge"));
                        let vval = vmerge.and_then(|vm| w_attr(&d.nodes[vm], "val"));
                        let td = if vmerge.is_some() && matches!(vval, None | Some("continue")) {
                            let td = owner[col]
                                .ok_or_else(|| Error::format("Invalid DOCX table merge"))?;
                            if span[col] != cols {
                                return Err(Error::format("Invalid DOCX table merge"));
                            }
                            if owner[col..col + cols].iter().any(|&o| o != Some(td)) {
                                return Err(Error::format("Invalid DOCX table merge"));
                            }
                            rows[col] += 1;
                            self.out.nodes[td].set_attribute("rowspan", rows[col].to_string())?;
                            td
                        } else {
                            if let Some(vv) = vval
                                && vv != "restart"
                            {
                                return Err(Error::format("Invalid DOCX table merge"));
                            }
                            let td = self.make(tr, NodeKind::Cell, "td", None)?;
                            if cols > 1 {
                                self.out.nodes[td].set_attribute("colspan", cols.to_string())?;
                            }
                            for k in col..col + cols {
                                owner[k] = vmerge.map(|_| td);
                                span[k] = cols;
                                rows[k] = 1;
                            }
                            td
                        };
                        for slot in touched.iter_mut().take(col + cols).skip(col) {
                            *slot = true;
                        }
                        self.children(d, td, ci, depth + 1)?;
                        col += cols;
                    }
                    cell = next_cell;
                }
                let after =
                    match child_word(d, ri, "trPr").and_then(|p| w_child_val(d, p, "gridAfter")) {
                        Some(s) => parse_word_int(Some(s))
                            .filter(|&n| n >= 0 && col + n as usize <= 256)
                            .ok_or_else(|| Error::format("Invalid DOCX table gridAfter"))?
                            as usize,
                        None => 0,
                    };
                self.emit_gap(tr, after)?;
                for (k, &t) in touched.iter().enumerate() {
                    if !t {
                        owner[k] = None;
                    }
                }
            }
            row = d.nodes[ri].next_sibling;
        }
        Ok(())
    }

    fn emit_gap(&mut self, tr: usize, count: usize) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let td = self.make(tr, NodeKind::Cell, "td", None)?;
        if count > 1 {
            self.out.nodes[td].set_attribute("colspan", count.to_string())?;
        }
        Ok(())
    }

    fn append_notes(&mut self, body: usize, endnote: bool) -> Result<()> {
        let count = if endnote {
            self.endnote_count
        } else {
            self.footnote_count
        };
        if count == 0 {
            return Ok(());
        }
        let rel_kind = if endnote { "endnotes" } else { "footnotes" };
        let part = self
            .rels
            .values()
            .find(|r| rel_type_matches(&r.kind, rel_kind))
            .cloned()
            .ok_or_else(|| Error::format("Referenced DOCX notes part is missing or invalid"))?;
        if part.external {
            return Err(Error::format("External DOCX notes part unsupported"));
        }
        let path = self.resolve_target(&part)?;
        let relpath =
            relationship_path(&path).ok_or_else(|| Error::limit("DOCX note rels path too long"))?;
        let bytes = self.read_member_req(&path)?;
        let notes_doc = parse_xml_memory_tree(&bytes, rel_kind)?;
        let r = first_elem(&notes_doc);
        if !is_word(&notes_doc.nodes[r], rel_kind) {
            return Err(Error::format("Invalid DOCX notes root"));
        }
        let item_tag = if endnote { "endnote" } else { "footnote" };
        let mut entries = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut child = notes_doc.nodes[r].first_child;
        while let Some(ci) = child {
            let v = &notes_doc.nodes[ci];
            if is_word(v, item_tag) {
                let ntype = w_attr(v, "type");
                if ntype.is_none() || ntype == Some("normal") {
                    let id = parse_word_int(w_attr(v, "id"))
                        .filter(|&n| n >= 0)
                        .ok_or_else(|| Error::format("Invalid DOCX note id"))?;
                    if !seen.insert(id) {
                        return Err(Error::format("Duplicate DOCX note id"));
                    }
                    entries.insert(id, ci);
                }
            }
            child = v.next_sibling;
        }
        let new_rels = self.read_rels(&relpath)?;
        let old_rels = std::mem::replace(&mut self.rels, new_rels);
        let old_main = std::mem::replace(&mut self.main_path, path);
        let section = self.make(body, NodeKind::Section, "section", None)?;
        self.out.nodes[section].set_attribute("role", "doc-endnotes")?;

        let matching: Vec<(usize, i32)> = self
            .notes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.endnote == endnote)
            .map(|(i, n)| (i, n.id))
            .collect();
        let mut res = Ok(());
        for (idx, nid) in matching {
            let Some(&src_node) = entries.get(&nid) else {
                res = Err(Error::format("DOCX note reference has no body"));
                break;
            };
            let note_el = self.make(section, NodeKind::Note, "aside", None)?;
            if let Err(e) = self.out.nodes[note_el]
                .set_attribute("id", format!("{item_tag}-{nid}"))
                .and_then(|()| {
                    self.out.nodes[note_el].set_attribute(
                        "role",
                        if endnote {
                            "doc-endnote"
                        } else {
                            "doc-footnote"
                        },
                    )
                })
            {
                res = Err(e);
                break;
            }
            self.current_note = Some(idx);
            if let Err(e) = self.children(&notes_doc, note_el, src_node, 0) {
                res = Err(e);
                break;
            }
        }
        self.current_note = None;
        self.rels = old_rels;
        self.main_path = old_main;
        res
    }
}

fn first_elem(doc: &Document) -> usize {
    doc.nodes[doc.chapters[0].root].first_child.unwrap_or(0)
}

fn is_word(node: &exreader_core::document::DocNode, tag: &str) -> bool {
    let Some(name) = node.name.as_deref() else {
        return false;
    };
    (name.starts_with(W) || name.starts_with(WS)) && local_name(name) == tag
}

fn w_attr<'a>(node: &'a exreader_core::document::DocNode, key: &str) -> Option<&'a str> {
    node.attribute(&format!("{W}{key}"))
        .or_else(|| node.attribute(&format!("{WS}{key}")))
}

fn r_attr<'a>(node: &'a exreader_core::document::DocNode, key: &str) -> Option<&'a str> {
    node.attribute(&format!("{R}{key}"))
        .or_else(|| node.attribute(&format!("{RS}{key}")))
}

fn child_word(d: &Document, node: usize, tag: &str) -> Option<usize> {
    let mut c = d.nodes[node].first_child;
    while let Some(ci) = c {
        if is_word(&d.nodes[ci], tag) {
            return Some(ci);
        }
        c = d.nodes[ci].next_sibling;
    }
    None
}

fn w_child_val<'a>(d: &'a Document, node: usize, tag: &str) -> Option<&'a str> {
    let ci = child_word(d, node, tag)?;
    w_attr(&d.nodes[ci], "val")
}

fn is_on(s: &str) -> bool {
    !matches!(s, "0" | "false" | "off")
}

fn is_on_opt(s: Option<&str>) -> bool {
    s.is_none_or(is_on)
}

fn parse_word_int(s: Option<&str>) -> Option<i32> {
    let s = s?;
    if s.is_empty() || s.len() > 10 {
        return None;
    }
    let n = s.parse::<i64>().ok()?;
    (-10_000_000..=10_000_000).contains(&n).then_some(n as i32)
}

fn push_scaled_px(css: &mut String, prop: &str, s: Option<&str>, scale: f64) {
    if let Some(n) = parse_word_int(s) {
        let _ = write!(css, "{prop}:{:.4}px;", f64::from(n) * scale);
    }
}

fn push_hex_color(css: &mut String, prop: &str, s: Option<&str>) {
    if let Some(hex) = s
        && hex.len() == 6
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        css.push_str(prop);
        css.push_str(":#");
        css.push_str(hex);
        css.push(';');
    }
}

fn rel_type_matches(rel_type: &str, wanted: &str) -> bool {
    const TRANS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";
    const STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships/";
    rel_type.strip_prefix(TRANS) == Some(wanted) || rel_type.strip_prefix(STRICT) == Some(wanted)
}

fn relationship_path(part: &str) -> Option<String> {
    let (dir, file) = match part.rfind('/') {
        Some(pos) => (&part[..=pos], &part[pos + 1..]),
        None => ("", part),
    };
    let out = format!("{dir}_rels/{file}.rels");
    (out.len() < 2048).then_some(out)
}

fn alternate_content(d: &Document, node: usize) -> Option<usize> {
    let wanted = format!("{MC_NS}AlternateContent");
    if d.nodes[node].name.as_deref() != Some(wanted.as_str()) {
        return None;
    }
    let fb = format!("{MC_NS}Fallback");
    let ch = format!("{MC_NS}Choice");
    let mut choice = None;
    let mut c = d.nodes[node].first_child;
    while let Some(ci) = c {
        let name = d.nodes[ci].name.as_deref();
        if name == Some(fb.as_str()) {
            return Some(ci);
        }
        if choice.is_none() && name == Some(ch.as_str()) {
            choice = Some(ci);
        }
        c = d.nodes[ci].next_sibling;
    }
    choice
}

fn number_props(d: &Document, ppr: usize, id: &mut i32, lvl: &mut i32) -> Result<()> {
    let Some(np) = child_word(d, ppr, "numPr") else {
        return Ok(());
    };
    if let Some(s) = w_child_val(d, np, "numId") {
        *id = parse_word_int(Some(s))
            .filter(|&n| n >= 0)
            .ok_or_else(|| Error::format("Invalid DOCX numId"))?;
    }
    if let Some(s) = w_child_val(d, np, "ilvl") {
        *lvl = parse_word_int(Some(s))
            .filter(|&n| (0..=8).contains(&n))
            .ok_or_else(|| Error::format("Invalid DOCX ilvl"))?;
    }
    Ok(())
}

fn read_level(d: &Document, node: usize, level: i32) -> Result<NumLevel> {
    let start = match w_child_val(d, node, "start") {
        Some(s) => {
            parse_word_int(Some(s)).ok_or_else(|| Error::format("Invalid DOCX numbering start"))?
        }
        None => 1,
    };
    let restart = match w_child_val(d, node, "lvlRestart") {
        Some(s) => {
            let n = parse_word_int(Some(s))
                .filter(|&v| v >= 0 && v <= level + 1)
                .ok_or_else(|| Error::format("Invalid DOCX lvlRestart"))?;
            n.min(level) - 1
        }
        None => level - 1,
    };
    let format = w_child_val(d, node, "numFmt")
        .unwrap_or("decimal")
        .to_owned();
    let pattern = w_child_val(d, node, "lvlText").map(str::to_owned);
    let suffix = w_child_val(d, node, "suff").unwrap_or("tab").to_owned();
    let legal = child_word(d, node, "isLgl").is_some_and(|n| is_on_opt(w_attr(&d.nodes[n], "val")));
    Ok(NumLevel {
        start,
        restart,
        legal,
        format,
        pattern,
        suffix,
        properties: None,
    })
}

fn image_mime_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

fn extract_core_metadata(core: &Document, out: &mut Document) {
    for node in &core.nodes {
        let Some(name) = node.name.as_deref() else {
            continue;
        };
        let local = local_name(name);
        let key = match local {
            "title" => "http://purl.org/dc/terms/title",
            "creator" => "http://purl.org/dc/terms/creator",
            "subject" => "http://purl.org/dc/terms/subject",
            "description" => "http://purl.org/dc/terms/description",
            "language" => "http://purl.org/dc/terms/language",
            _ => continue,
        };
        let Ok(text) = core.raw_text_of(
            core.nodes
                .iter()
                .position(|n| std::ptr::eq(n, node))
                .unwrap_or(0),
        ) else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if local == "title" && out.title.is_empty() {
            trimmed.clone_into(&mut out.title);
        }
        if local == "language" && out.language.is_none() {
            out.language = Some(trimmed.to_owned());
        }
        out.metadata.push(MetadataEntry::new(key, trimmed));
    }
}
