// SPDX-License-Identifier: MIT

//! Lossless OPC-backed DOCX read/write, durable atomic file save with reopen
//! verification, and header/footer text & flag editing mirroring `src/docx_edit_io.c`.

use std::fs::{File, OpenOptions};
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use exreader_core::error::{Error, Limits, Result};
use exreader_core::source::read_file_limited;
use zip::ZipWriter;

use crate::archive::{MAX_ZIP_MEMBERS, open_zip, read_zip_index};
use crate::docx::decode_package;
use crate::xml::parse_xml_memory_tree;

use super::footnote::{decode_footnotes, package_footnotes, prepare_footnotes};
use super::image::{decode_images, prepare_images, write_image, zip_add_part};
use super::model::is_valid_edit_utf8;
use super::table::{decode_table, write_table};
use super::xml_util::{
    AttrEdit, CT_NS, R, REL_NS, RS, SourceXml, W, WS, decode_para_props, decode_runs,
    decode_section_props, escape_xml, is_on, is_trivia_block, is_word, main_part, parse_source_xml,
    part_named, part_path_valid, property_rank, rel_path_for, resolve_target, scalar,
    section_start, wa, write_paragraph, xml_attrs, xml_child, xml_end, xml_locate, xml_ns, xml_raw,
    xml_start,
};
use super::{
    EditBlock, EditBlockKind, EditDocument, EditOptions, EditParaProps, EditPart, EditRun,
    EditRunKind, EditRunProps, EditSection,
};

const DEFAULT_RPR: &str = "<w:rPr><w:rFonts w:ascii=\"Times New Roman\" w:hAnsi=\"Times New Roman\" w:eastAsia=\"Times New Roman\" w:cs=\"Times New Roman\"/><w:sz w:val=\"24\"/><w:szCs w:val=\"24\"/></w:rPr>";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

impl EditDocument {
    /// Decode a DOCX archive from memory bytes (`exr_edit_docx_read`).
    ///
    /// Reuses `crate::docx::decode_package` for semantic, relationship, image,
    /// numbering, style-cycle, and note validation, while retaining raw OPC parts
    /// and byte spans for lossless round-trip serialization.
    pub fn read_docx(data: &[u8], options: Option<EditOptions>) -> Result<Self> {
        if data.is_empty() {
            return Err(Error::argument("Missing DOCX input"));
        }
        if data.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("DOCX exceeds input limit"));
        }
        let _ = decode_package(data)?;

        let mut zip = open_zip(data)?;
        if zip.len() > MAX_ZIP_MEMBERS {
            return Err(Error::limit("DOCX exceeds 10000 members"));
        }
        let mut parts = Vec::with_capacity(zip.len());
        let mut total = 0usize;
        let max_total = Limits::MAX_INPUT as usize;
        for i in 0..zip.len() {
            let is_dir = zip
                .by_index_raw(i)
                .map_err(|e| Error::format(format!("Invalid DOCX ZIP member: {e}")))?
                .is_dir();
            if is_dir {
                let raw_name = zip.by_index_raw(i).unwrap().name().to_owned();
                if !part_path_valid(&raw_name) {
                    return Err(Error::format("Invalid DOCX part path"));
                }
                parts.push(EditPart {
                    id: 0,
                    name: raw_name,
                    data: Arc::from([]),
                });
                continue;
            }
            let (name, bytes) = read_zip_index(&mut zip, i, max_total, &mut total, max_total)?;
            if !part_path_valid(&name) {
                return Err(Error::format("Invalid DOCX part path"));
            }
            parts.push(EditPart {
                id: 0,
                name,
                data: Arc::from(bytes),
            });
        }
        let main = main_part(&parts)?;
        let p = part_named(&parts, &main).ok_or_else(|| Error::format("Missing DOCX main part"))?;
        let x = parse_source_xml(&p.data, "document")?;
        if x.body.is_none() {
            return Err(Error::format("DOCX missing w:body"));
        }
        if let (Some(tree), Some(root)) = (x.tree.as_ref(), x.root)
            && !is_word(&tree.nodes[root], "document")
        {
            return Err(Error::format("Invalid DOCX root element"));
        }
        let (mut sections, mut blocks) = decode_blocks(&x)?;
        decode_footnotes(&x, &parts, &main, &mut blocks)?;
        decode_images(&x, &parts, &main, &mut blocks, sections.len())?;
        for s in &mut sections {
            if s.id == 0 {
                s.id = 1;
            }
        }
        Self::create(&sections, &blocks, &parts, options)
    }

    /// Open and decode a DOCX file from disk (`exr_edit_docx_open`).
    pub fn open_docx(path: impl AsRef<Path>, options: Option<EditOptions>) -> Result<Self> {
        let bytes = read_file_limited(path, Limits::MAX_INPUT)?;
        Self::read_docx(&bytes, options)
    }

    /// Serialize this editable document as a lossless DOCX byte archive
    /// (`exr_edit_docx_write`).
    pub fn write_docx(&self) -> Result<Vec<u8>> {
        let parts = self.parts();
        let sections = self.sections();
        let nb = self.block_count();
        if sections.is_empty() {
            return Err(Error::argument("Editable document has no sections"));
        }
        for p in parts {
            if !part_path_valid(&p.name) {
                return Err(Error::argument("Invalid DOCX part path"));
            }
        }
        let main = if parts.is_empty() {
            "word/document.xml".to_owned()
        } else {
            main_part(parts)?
        };
        let orig_part = part_named(parts, &main);
        let mut x = match orig_part {
            Some(p) => {
                let parsed = parse_source_xml(&p.data, "document")?;
                if parsed.body.is_none() {
                    return Err(Error::format("DOCX missing w:body"));
                }
                parsed
            }
            None => SourceXml::default(),
        };
        let notes = prepare_footnotes(self, &mut x, parts, &main)?;
        let images = prepare_images(self, &main, &x)?;

        for i in 0..nb {
            let block = self.block_at(i).unwrap();
            if block.kind != EditBlockKind::Paragraph {
                continue;
            }
            let node = if block.opaque_xml.is_empty() {
                None
            } else {
                let found = xml_locate(&x, &block.opaque_xml, "p", None);
                if found.is_none() {
                    return Err(Error::unsupported(
                        "Paragraph template requires its original DOCX main part",
                    ));
                }
                found
            };
            for r in &block.runs {
                if r.kind == EditRunKind::Text
                    && !r.opaque_xml.is_empty()
                    && xml_locate(&x, &r.opaque_xml, "r", node).is_none()
                {
                    return Err(Error::unsupported(
                        "Text run template requires its original DOCX main part",
                    ));
                }
            }
        }

        let mut sn: Vec<Option<usize>> = vec![None; sections.len()];
        let mut xml = Vec::new();
        if let (Some(tree), Some(body)) = (x.tree.as_ref(), x.body) {
            let mut si = 0usize;
            let mut ci = tree.nodes[body].first_child;
            while let Some(i) = ci {
                let s = if is_word(&tree.nodes[i], "sectPr") {
                    Some(i)
                } else {
                    xml_child(&x, xml_child(&x, Some(i), "pPr"), "sectPr")
                };
                if s.is_some() && si < sn.len() {
                    sn[si] = s;
                    si += 1;
                }
                ci = tree.nodes[i].next_sibling;
            }
            xml.extend_from_slice(&x.bytes[..x.spans[body].start]);
            xml_start(&mut xml, &x, Some(body), "body");
        } else {
            xml.extend_from_slice(
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:document xmlns:w=\"{W}\" xmlns:r=\"{R}\"><w:body>"
                )
                .as_bytes(),
            );
        }

        let mut j = 0usize;
        let mut image_idx = 0usize;
        let ns = sections.len();
        for si in 0..ns {
            let mut original = decode_section_props(&x, sn[si]);
            original.id = sections[si].id;
            let paragraph_break = si + 1 < ns
                || sn[si].is_some_and(|s| x.tree.as_ref().unwrap().nodes[s].parent != x.body);
            let mut section_xml_buf = Vec::new();
            write_section_xml(
                &mut section_xml_buf,
                &x,
                sn[si],
                &sections[si],
                parts.is_empty(),
                self.first_override(si),
            );
            let mut emitted = false;
            while j < nb {
                let b = self.block_at(j).unwrap();
                if b.section_id != sections[si].id {
                    break;
                }
                if !paragraph_break
                    && si + 1 == ns
                    && let Some(sect_n) = sn[si]
                    && j + 1 == nb
                    && is_trivia_block(b)
                    && let Some(body) = x.body
                    && b.opaque_xml == x.bytes[x.spans[sect_n].end..x.spans[body].close]
                {
                    xml.extend_from_slice(&section_xml_buf);
                    xml.extend_from_slice(&b.opaque_xml);
                    emitted = true;
                    j += 1;
                    continue;
                }
                let mut next = j + 1;
                while next < nb {
                    let nb_item = self.block_at(next).unwrap();
                    if nb_item.section_id != b.section_id {
                        break;
                    }
                    let skip = is_trivia_block(nb_item)
                        || nb_item
                            .image
                            .as_ref()
                            .is_some_and(|im| im.anchor_run_id != 0);
                    if !skip {
                        break;
                    }
                    next += 1;
                }
                match b.kind {
                    EditBlockKind::Paragraph => {
                        let last = paragraph_break
                            && (next == nb
                                || self.block_at(next).unwrap().section_id != b.section_id);
                        if last {
                            let node = xml_locate(&x, &b.opaque_xml, "p", None);
                            let unchanged_in_place = self.first_override(si) < 0
                                && sn[si].is_some()
                                && original == sections[si]
                                && xml_child(&x, xml_child(&x, node, "pPr"), "sectPr") == sn[si];
                            let repl = (!unchanged_in_place).then_some(section_xml_buf.as_slice());
                            write_paragraph(&mut xml, &x, b, sn[si], repl)?;
                            emitted = true;
                        } else {
                            write_paragraph(&mut xml, &x, b, None, None)?;
                        }
                    }
                    EditBlockKind::PageBreak => {
                        let w_ns = xml_ns(&x);
                        xml.extend_from_slice(
                            format!(
                                "<w:p xmlns:w=\"{w_ns}\"><w:r><w:br w:type=\"page\"/></w:r></w:p>"
                            )
                            .as_bytes(),
                        );
                    }
                    EditBlockKind::Table => {
                        write_table(&mut xml, &x, b)?;
                    }
                    EditBlockKind::Image => {
                        if b.image.as_ref().is_some_and(|im| im.anchor_run_id != 0) {
                            j += 1;
                            continue;
                        }
                        if image_idx >= images.len() {
                            return Err(Error::argument("Image output count mismatch"));
                        }
                        write_image(&mut xml, &x, &images[image_idx]);
                        image_idx += 1;
                    }
                    EditBlockKind::OpaqueBlock => {
                        xml.extend_from_slice(&b.opaque_xml);
                    }
                }
                j += 1;
            }
            if paragraph_break && !emitted {
                let w_ns = xml_ns(&x);
                xml.extend_from_slice(format!("<w:p xmlns:w=\"{w_ns}\"><w:pPr>").as_bytes());
                xml.extend_from_slice(&section_xml_buf);
                xml.extend_from_slice(b"</w:pPr></w:p>");
            } else if si + 1 == ns
                && !paragraph_break
                && !emitted
                && (orig_part.is_none()
                    || sn[si].is_some()
                    || self.first_override(si) >= 0
                    || original != sections[si])
            {
                xml.extend_from_slice(&section_xml_buf);
            }
        }
        if j != nb {
            return Err(Error::argument("Blocks do not match section list"));
        }
        if let Some(body) = x.body {
            xml_end(&mut xml, &x, Some(body), "body");
            xml.extend_from_slice(&x.bytes[x.spans[body].end..]);
        } else {
            xml.extend_from_slice(b"</w:body></w:document>");
        }

        let _ = parse_xml_memory_tree(&xml, "document")?;

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            if parts.is_empty() {
                let types = "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/header1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/></Types>";
                let rels = format!(
                    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"officeDocument\" Type=\"{R}/officeDocument\" Target=\"word/document.xml\"/></Relationships>"
                );
                let dr = format!(
                    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"exrHeader\" Type=\"{R}/header\" Target=\"header1.xml\"/><Relationship Id=\"exrStyles\" Type=\"{R}/styles\" Target=\"styles.xml\"/></Relationships>"
                );
                let styles = format!(
                    "<w:styles xmlns:w=\"{W}\"><w:docDefaults><w:rPrDefault>{DEFAULT_RPR}</w:rPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/>{DEFAULT_RPR}</w:style></w:styles>"
                );
                let header = format!(
                    "<w:hdr xmlns:w=\"{W}\"><w:p><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/><w:jc w:val=\"right\"/>{DEFAULT_RPR}</w:pPr><w:fldSimple w:instr=\" PAGE \" w:dirty=\"true\"><w:r>{DEFAULT_RPR}<w:t>1</w:t></w:r></w:fldSimple><w:fldSimple w:instr=\" DATE \\@ &quot;MMMM d, yyyy&quot; \" w:dirty=\"true\"><w:r>{DEFAULT_RPR}<w:t> </w:t></w:r></w:fldSimple></w:p></w:hdr>"
                );
                let base = [
                    EditPart {
                        id: 0,
                        name: "[Content_Types].xml".to_owned(),
                        data: Arc::from(types.as_bytes().to_vec()),
                    },
                    EditPart {
                        id: 0,
                        name: "_rels/.rels".to_owned(),
                        data: Arc::from(rels.into_bytes()),
                    },
                    EditPart {
                        id: 0,
                        name: "word/_rels/document.xml.rels".to_owned(),
                        data: Arc::from(dr.into_bytes()),
                    },
                    EditPart {
                        id: 0,
                        name: "word/styles.xml".to_owned(),
                        data: Arc::from(styles.into_bytes()),
                    },
                    EditPart {
                        id: 0,
                        name: "word/header1.xml".to_owned(),
                        data: Arc::from(header.into_bytes()),
                    },
                ];
                package_footnotes(&mut zip, &base, &main, &xml, &images, &notes)?;
            } else {
                package_footnotes(&mut zip, parts, &main, &xml, &images, &notes)?;
            }
            zip_add_part(&mut zip, &main, &xml)?;
            zip.finish()
                .map_err(|e| Error::limit(format!("DOCX ZIP finish failed: {e}")))?;
        }
        Ok(cursor.into_inner())
    }

    /// Write the editable document durably to a separate `output` path and verify
    /// that the written file reopens cleanly. Refuses overwriting `source_path`.
    pub fn write_docx_file(&self, output: &Path, source_path: Option<&Path>) -> Result<usize> {
        let bytes = self.write_docx()?;
        write_durable_file(output, source_path, &bytes)?;
        let _ = Self::open_docx(output, None)?;
        Ok(bytes.len())
    }

    /// Read editable plain text from a section's header or footer
    /// (`exr_edit_header_footer_text`).
    ///
    /// `variant`: `0` = default, `1` = first, `2` = even.
    pub fn header_footer_text(
        &self,
        section_id: u64,
        footer: bool,
        variant: usize,
    ) -> Result<String> {
        let Some(si) = self.section_index(section_id) else {
            return Err(Error::argument("Invalid section ID"));
        };
        if variant > 2 {
            return Err(Error::argument("Invalid header/footer variant"));
        }
        let Some((part, _)) = self.story_part(si, footer, variant)? else {
            return Ok(String::new());
        };
        let x = parse_source_xml(&part.data, if footer { "ftr" } else { "hdr" })?;
        let mut out = String::new();
        let mut paragraphs = 0usize;
        if let (Some(tree), Some(root)) = (x.tree.as_ref(), x.root) {
            let mut ci = tree.nodes[root].first_child;
            while let Some(i) = ci {
                if is_word(&tree.nodes[i], "p") {
                    let runs = story_decode_runs(&x, i);
                    if runs.iter().any(|r| r.kind == EditRunKind::Text) {
                        if paragraphs > 0 {
                            out.push('\n');
                        }
                        paragraphs += 1;
                    }
                    for r in runs {
                        if r.kind == EditRunKind::Text {
                            out.push_str(&r.text);
                        }
                    }
                }
                ci = tree.nodes[i].next_sibling;
            }
        }
        Ok(out)
    }

    /// Replace plain text in a section's header or footer while keeping fields,
    /// bookmarks, hyperlinks, extensions, and tables intact
    /// (`exr_edit_set_header_footer_text`).
    pub fn set_header_footer_text(
        &mut self,
        section_id: u64,
        footer: bool,
        variant: usize,
        text: &str,
    ) -> Result<()> {
        self.ready()?;
        if text.len() as u64 > Limits::MAX_INPUT {
            return Err(self.fail(Error::limit("Header/footer text exceeds limit")));
        }
        if variant > 2 || !is_valid_edit_utf8(text) {
            return Err(self.fail(Error::argument("Invalid header/footer variant or text")));
        }
        let Some(si) = self.section_index(section_id) else {
            return Err(self.fail(Error::argument("Invalid section ID")));
        };
        let auto_tx = if self.transaction_active() {
            None
        } else {
            Some(self.begin()?)
        };
        let res = (|| -> Result<()> {
            self.story_seed(si)?;
            let (word_ns, rel_ns) = self.story_namespaces()?;
            let mut value = self.sections()[si].clone();
            let existing = self.story_part(si, footer, variant)?;
            let xml = story_patch_text(existing.as_ref().map(|(p, _)| p), footer, word_ns, text)?;
            let mut updates: Vec<(String, Arc<[u8]>)> = Vec::new();
            let target_path = if let Some((_, path)) = existing {
                path
            } else {
                let (main, rp, rels) = self.story_rels()?;
                let dir = match main.rfind('/') {
                    Some(pos) => &main[..=pos],
                    None => "",
                };
                let kind = if footer { "footer" } else { "header" };
                let mut k = 1usize;
                let (path, target) = loop {
                    let t = format!("{kind}{k}.xml");
                    let p = format!("{dir}{t}");
                    if p.len() >= 2048 {
                        return Err(Error::limit("Header/footer path too long"));
                    }
                    if part_named(self.parts(), &p).is_none() {
                        break (p, t);
                    }
                    k += 1;
                };
                let mut rk = 1usize;
                let rid_prefix = if footer { "exrFooter" } else { "exrHeader" };
                let rid = loop {
                    let candidate = format!("{rid_prefix}{rk}");
                    if story_relationship(rels.as_ref(), Some(&candidate), None).is_none() {
                        break candidate;
                    }
                    rk += 1;
                };
                if footer {
                    value.footer_refs[variant].clone_from(&rid);
                } else {
                    value.header_refs[variant].clone_from(&rid);
                }
                let relbuf = story_add_relationship(
                    part_named(self.parts(), &rp),
                    &rid,
                    kind,
                    &target,
                    rel_ns,
                )?;
                let typesbuf =
                    story_add_type(part_named(self.parts(), "[Content_Types].xml"), &path, kind)?;
                updates.push((rp, Arc::from(relbuf)));
                updates.push(("[Content_Types].xml".to_owned(), Arc::from(typesbuf)));
                path
            };
            updates.insert(0, (target_path, Arc::from(xml)));
            let borrowed: Vec<(&str, Arc<[u8]>)> = updates
                .iter()
                .map(|(n, d)| (n.as_str(), Arc::clone(d)))
                .collect();
            self.package_update(si, Some(value), &borrowed, -1)
        })();
        if let Some(tx) = auto_tx {
            if let Err(err) = res {
                let _ = self.rollback(tx);
                return Err(self.fail(err));
            }
            self.commit(tx)
        } else {
            res.map_err(|e| self.fail(e))
        }
    }

    /// Query section-local `first` (`titlePg`) and document-wide `even`
    /// (`evenAndOddHeaders`) flags (`exr_edit_header_footer_flags`).
    pub fn header_footer_flags(&self, section_id: u64) -> Result<(bool, bool)> {
        let Some(si) = self.section_index(section_id) else {
            return Err(Error::argument("Invalid section ID"));
        };
        let parts = self.parts();
        let main = if parts.is_empty() {
            "word/document.xml".to_owned()
        } else {
            main_part(parts)?
        };
        let mut first = false;
        let ov = self.first_override(si);
        if ov >= 0 {
            first = ov != 0;
        } else if let Some(part) = part_named(parts, &main) {
            let x = parse_source_xml(&part.data, "document")?;
            if let (Some(tree), Some(body)) = (x.tree.as_ref(), x.body) {
                let mut k = 0usize;
                let mut ci = tree.nodes[body].first_child;
                while let Some(i) = ci {
                    let sect = if is_word(&tree.nodes[i], "sectPr") {
                        Some(i)
                    } else {
                        xml_child(&x, xml_child(&x, Some(i), "pPr"), "sectPr")
                    };
                    if let Some(sn) = sect {
                        if k == si {
                            if let Some(tp) = xml_child(&x, Some(sn), "titlePg") {
                                first = is_on(wa(&tree.nodes[tp], "val"));
                            }
                            break;
                        }
                        k += 1;
                    }
                    ci = tree.nodes[i].next_sibling;
                }
            }
        }
        let mut even = false;
        let (_, _, rels) = self.story_rels()?;
        if let Some(node) = story_relationship(rels.as_ref(), None, Some("settings")) {
            let rtree = rels.as_ref().unwrap().tree.as_ref().unwrap();
            let target = rtree.nodes[node]
                .attribute("Target")
                .ok_or_else(|| Error::format("Invalid settings relationship"))?;
            let path = resolve_target(&main, target)
                .ok_or_else(|| Error::format("Invalid settings target"))?;
            let sp =
                part_named(parts, &path).ok_or_else(|| Error::format("Missing settings part"))?;
            let sx = parse_source_xml(&sp.data, "settings")?;
            if let (Some(stree), Some(sroot)) = (sx.tree.as_ref(), sx.root)
                && let Some(ev) = xml_child(&sx, Some(sroot), "evenAndOddHeaders")
            {
                even = is_on(wa(&stree.nodes[ev], "val"));
            }
        }
        Ok((first, even))
    }

    /// Set section-local `first` (`titlePg`) and document-wide `even`
    /// (`evenAndOddHeaders`) flags (`exr_edit_set_header_footer_flags`).
    pub fn set_header_footer_flags(
        &mut self,
        section_id: u64,
        first: bool,
        even: bool,
    ) -> Result<()> {
        self.ready()?;
        let Some(si) = self.section_index(section_id) else {
            return Err(self.fail(Error::argument("Invalid section ID")));
        };
        let auto_tx = if self.transaction_active() {
            None
        } else {
            Some(self.begin()?)
        };
        let res = (|| -> Result<()> {
            self.story_seed(si)?;
            let (word_ns, rel_ns) = self.story_namespaces()?;
            let (main, rp, rels) = self.story_rels()?;
            let mut updates: Vec<(String, Arc<[u8]>)> = Vec::new();
            let (path, existing_part) =
                if let Some(node) = story_relationship(rels.as_ref(), None, Some("settings")) {
                    let rtree = rels.as_ref().unwrap().tree.as_ref().unwrap();
                    let target = rtree.nodes[node]
                        .attribute("Target")
                        .ok_or_else(|| Error::format("Invalid settings relationship"))?;
                    let p = resolve_target(&main, target)
                        .ok_or_else(|| Error::format("Invalid settings target"))?;
                    let pt = part_named(self.parts(), &p)
                        .cloned()
                        .ok_or_else(|| Error::format("Missing settings part"))?;
                    (p, Some(pt))
                } else {
                    let dir = match main.rfind('/') {
                        Some(pos) => &main[..=pos],
                        None => "",
                    };
                    let mut k = 1usize;
                    let (p, target) = loop {
                        let t = if k == 1 {
                            "settings.xml".to_owned()
                        } else {
                            format!("settings{k}.xml")
                        };
                        let full = format!("{dir}{t}");
                        if full.len() >= 2048 {
                            return Err(Error::limit("Settings path too long"));
                        }
                        if part_named(self.parts(), &full).is_none() {
                            break (full, t);
                        }
                        k += 1;
                    };
                    let mut rk = 1usize;
                    let rid = loop {
                        let candidate = format!("exrSettings{rk}");
                        if story_relationship(rels.as_ref(), Some(&candidate), None).is_none() {
                            break candidate;
                        }
                        rk += 1;
                    };
                    let relbuf = story_add_relationship(
                        part_named(self.parts(), &rp),
                        &rid,
                        "settings",
                        &target,
                        rel_ns,
                    )?;
                    let typesbuf = story_add_type(
                        part_named(self.parts(), "[Content_Types].xml"),
                        &p,
                        "settings",
                    )?;
                    updates.push((rp, Arc::from(relbuf)));
                    updates.push(("[Content_Types].xml".to_owned(), Arc::from(typesbuf)));
                    (p, None)
                };

            let mut settings_buf = Vec::new();
            let mut emitted = false;
            if let Some(sp) = existing_part {
                let sx = parse_source_xml(&sp.data, "settings")?;
                let (Some(root), Some(tree)) = (sx.root, sx.tree.as_ref()) else {
                    return Err(Error::format("Invalid settings.xml"));
                };
                settings_buf.extend_from_slice(&sx.bytes[..sx.spans[root].start]);
                xml_start(&mut settings_buf, &sx, Some(root), "settings");
                let has_existing = xml_child(&sx, Some(root), "evenAndOddHeaders").is_some();
                let mut at = sx.spans[root].open;
                let mut ci = tree.nodes[root].first_child;
                while let Some(i) = ci {
                    let cn = &tree.nodes[i];
                    if cn.name.is_some() {
                        let is_target = is_word(cn, "evenAndOddHeaders");
                        settings_buf.extend_from_slice(&sx.bytes[at..sx.spans[i].start]);
                        if even
                            && !emitted
                            && (is_target || (!has_existing && settings_after_even(cn)))
                        {
                            scalar(
                                &mut settings_buf,
                                &sx,
                                is_target.then_some(i),
                                "evenAndOddHeaders",
                                "1",
                            );
                            emitted = true;
                        }
                        if !is_target {
                            xml_raw(&mut settings_buf, &sx, Some(i));
                        }
                        at = sx.spans[i].end;
                    }
                    ci = cn.next_sibling;
                }
                settings_buf.extend_from_slice(&sx.bytes[at..sx.spans[root].close]);
                if even && !emitted {
                    scalar(&mut settings_buf, &sx, None, "evenAndOddHeaders", "1");
                }
                xml_end(&mut settings_buf, &sx, Some(root), "settings");
                settings_buf.extend_from_slice(&sx.bytes[sx.spans[root].end..]);
            } else {
                settings_buf
                    .extend_from_slice(format!("<w:settings xmlns:w=\"{word_ns}\">").as_bytes());
                if even {
                    settings_buf.extend_from_slice(
                        format!("<w:evenAndOddHeaders xmlns:w=\"{word_ns}\"/>").as_bytes(),
                    );
                }
                settings_buf.extend_from_slice(b"</w:settings>");
            }
            updates.insert(0, (path, Arc::from(settings_buf)));
            let borrowed: Vec<(&str, Arc<[u8]>)> = updates
                .iter()
                .map(|(n, d)| (n.as_str(), Arc::clone(d)))
                .collect();
            self.package_update(si, None, &borrowed, i8::from(first))
        })();
        if let Some(tx) = auto_tx {
            if let Err(err) = res {
                let _ = self.rollback(tx);
                return Err(self.fail(err));
            }
            self.commit(tx)
        } else {
            res.map_err(|e| self.fail(e))
        }
    }

    fn section_index(&self, section_id: u64) -> Option<usize> {
        self.sections().iter().position(|s| s.id == section_id)
    }

    fn story_namespaces(&self) -> Result<(&'static str, &'static str)> {
        let parts = self.parts();
        if parts.is_empty() {
            return Ok((W, R));
        }
        let main = main_part(parts)?;
        let Some(p) = part_named(parts, &main) else {
            return Ok((W, R));
        };
        let x = parse_source_xml(&p.data, "document")?;
        if xml_ns(&x) == WS {
            Ok((WS, RS))
        } else {
            Ok((W, R))
        }
    }

    fn story_rels(&self) -> Result<(String, String, Option<SourceXml>)> {
        let parts = self.parts();
        let main = if parts.is_empty() {
            "word/document.xml".to_owned()
        } else {
            main_part(parts)?
        };
        let rp = rel_path_for(&main).ok_or_else(|| Error::limit("Relationship path too long"))?;
        let rels = match part_named(parts, &rp) {
            Some(p) => Some(parse_source_xml(&p.data, "Relationships")?),
            None => None,
        };
        Ok((main, rp, rels))
    }

    fn story_part(
        &self,
        section_index: usize,
        footer: bool,
        variant: usize,
    ) -> Result<Option<(EditPart, String)>> {
        let sections = self.sections();
        let mut id: Option<&str> = None;
        for s in sections[..=section_index].iter().rev() {
            let cand = if footer {
                &s.footer_refs[variant]
            } else {
                &s.header_refs[variant]
            };
            if !cand.is_empty() {
                id = Some(cand.as_str());
                break;
            }
        }
        let Some(id) = id else {
            return Ok(None);
        };
        let (main, _, rels) = self.story_rels()?;
        let Some(node) = story_relationship(rels.as_ref(), Some(id), None) else {
            return Err(Error::format("Missing header/footer relationship"));
        };
        let rnode = &rels.as_ref().unwrap().tree.as_ref().unwrap().nodes[node];
        let ty = rnode.attribute("Type").unwrap_or("");
        let ok_type = if footer {
            ty == format!("{R}/footer") || ty == format!("{RS}/footer")
        } else {
            ty == format!("{R}/header") || ty == format!("{RS}/header")
        };
        if !ok_type {
            return Err(Error::format("Header/footer relationship type mismatch"));
        }
        if rnode.attribute("TargetMode") == Some("External") {
            return Err(Error::format("External header/footer unsupported"));
        }
        let target = rnode
            .attribute("Target")
            .ok_or_else(|| Error::format("Missing header/footer target"))?;
        let path = resolve_target(&main, target)
            .ok_or_else(|| Error::format("Invalid header/footer target"))?;
        let part = part_named(self.parts(), &path)
            .cloned()
            .ok_or_else(|| Error::format("Missing header/footer part"))?;
        Ok(Some((part, path)))
    }

    fn story_seed(&mut self, si: usize) -> Result<()> {
        if !self.parts().is_empty() {
            return Ok(());
        }
        let bytes = self.write_docx()?;
        let copy = Self::read_docx(&bytes, None)?;
        let borrowed: Vec<(&str, Arc<[u8]>)> = copy
            .parts()
            .iter()
            .map(|p| (p.name.as_str(), Arc::clone(&p.data)))
            .collect();
        self.package_update(si, None, &borrowed, -1)?;
        for (i, s) in copy.sections().iter().enumerate() {
            let mut val = self.sections()[i].clone();
            val.header_refs.clone_from(&s.header_refs);
            val.footer_refs.clone_from(&s.footer_refs);
            self.package_update(i, Some(val), &[], -1)?;
        }
        Ok(())
    }
}

fn story_relationship(
    rels: Option<&SourceXml>,
    id: Option<&str>,
    kind: Option<&str>,
) -> Option<usize> {
    let rels = rels?;
    let (tree, root) = (rels.tree.as_ref()?, rels.root?);
    let r_pfx = format!("{R}/");
    let rs_pfx = format!("{RS}/");
    let mut ci = tree.nodes[root].first_child;
    while let Some(i) = ci {
        let n = &tree.nodes[i];
        if let Some(want_id) = id
            && n.attribute("Id") == Some(want_id)
        {
            return Some(i);
        }
        if let Some(want_kind) = kind
            && let Some(ty) = n.attribute("Type")
            && (ty.strip_prefix(&r_pfx) == Some(want_kind)
                || ty.strip_prefix(&rs_pfx) == Some(want_kind))
        {
            return Some(i);
        }
        ci = n.next_sibling;
    }
    None
}

fn story_append_root(
    part: Option<&EditPart>,
    root_name: &str,
    space: &str,
    addition: &[u8],
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(p) = part {
        let x = parse_source_xml(&p.data, root_name)?;
        let root = x
            .root
            .ok_or_else(|| Error::format("Invalid package XML root"))?;
        out.extend_from_slice(&x.bytes[..x.spans[root].start]);
        xml_start(&mut out, &x, Some(root), root_name);
        out.extend_from_slice(&x.bytes[x.spans[root].open..x.spans[root].close]);
        out.extend_from_slice(addition);
        xml_end(&mut out, &x, Some(root), root_name);
        out.extend_from_slice(&x.bytes[x.spans[root].end..]);
    } else {
        out.extend_from_slice(format!("<{root_name} xmlns=\"{space}\">").as_bytes());
        out.extend_from_slice(addition);
        out.extend_from_slice(format!("</{root_name}>").as_bytes());
    }
    Ok(out)
}

fn story_add_relationship(
    part: Option<&EditPart>,
    id: &str,
    kind: &str,
    target: &str,
    rspace: &str,
) -> Result<Vec<u8>> {
    let mut add = Vec::new();
    add.extend_from_slice(format!("<Relationship xmlns=\"{REL_NS}\" Id=\"").as_bytes());
    escape_xml(&mut add, id.as_bytes());
    add.extend_from_slice(format!("\" Type=\"{rspace}/{kind}\" Target=\"").as_bytes());
    escape_xml(&mut add, target.as_bytes());
    add.extend_from_slice(b"\"/>");
    story_append_root(part, "Relationships", REL_NS, &add)
}

fn story_add_type(part: Option<&EditPart>, path: &str, kind: &str) -> Result<Vec<u8>> {
    let mut add = Vec::new();
    add.extend_from_slice(format!("<Override xmlns=\"{CT_NS}\" PartName=\"/").as_bytes());
    escape_xml(&mut add, path.as_bytes());
    add.extend_from_slice(
        format!(
            "\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.{kind}+xml\"/>"
        )
        .as_bytes(),
    );
    story_append_root(part, "Types", CT_NS, &add)
}

fn story_decode_runs(x: &SourceXml, p: usize) -> Vec<EditRun> {
    let mut runs = decode_runs(x, p);
    let Some(tree) = x.tree.as_ref() else {
        return runs;
    };
    let mut depth = 0u32;
    for r in &mut runs {
        let mut closing = 0u32;
        if let Some(n) = xml_locate(x, &r.opaque_xml, "r", Some(p)) {
            let mut ci = tree.nodes[n].first_child;
            while let Some(j) = ci {
                if is_word(&tree.nodes[j], "fldChar") {
                    match wa(&tree.nodes[j], "fldCharType") {
                        Some("begin") => depth += 1,
                        Some("end") => closing += 1,
                        _ => {}
                    }
                }
                ci = tree.nodes[j].next_sibling;
            }
        }
        if depth > 0 && r.kind == EditRunKind::Text {
            r.text.clear();
            r.kind = EditRunKind::OpaqueRun;
        }
        depth = depth.saturating_sub(closing);
    }
    runs
}

fn story_patch_text(
    part: Option<&EditPart>,
    footer: bool,
    word_ns: &str,
    text: &str,
) -> Result<Vec<u8>> {
    let tag = if footer { "ftr" } else { "hdr" };
    let mut out = Vec::new();
    let mut lines = text.split('\n').peekable();
    if let Some(p) = part {
        let x = parse_source_xml(&p.data, tag)?;
        let (Some(root), Some(tree)) = (x.root, x.tree.as_ref()) else {
            return Err(Error::format("Invalid header/footer XML"));
        };
        out.extend_from_slice(&x.bytes[..x.spans[root].start]);
        xml_start(&mut out, &x, Some(root), tag);
        let mut at = x.spans[root].open;
        let mut ci = tree.nodes[root].first_child;
        while let Some(i) = ci {
            let cn = &tree.nodes[i];
            if cn.name.is_some() {
                out.extend_from_slice(&x.bytes[at..x.spans[i].start]);
                if is_word(cn, "p") {
                    let mut runs = story_decode_runs(&x, i);
                    let props = decode_para_props(&x, xml_child(&x, Some(i), "pPr"));
                    let opaque_xml = x.bytes[x.spans[i].start..x.spans[i].end].to_vec();
                    let mut keep = false;
                    if let Some(line) = lines.next() {
                        keep = true;
                        let mut inserted = false;
                        for r in &mut runs {
                            if r.kind == EditRunKind::Text {
                                r.text.clear();
                                if !inserted {
                                    line.clone_into(&mut r.text);
                                    inserted = true;
                                }
                            }
                        }
                        if !inserted {
                            runs.push(EditRun {
                                id: 0,
                                kind: EditRunKind::Text,
                                text: line.to_owned(),
                                props: EditRunProps::default(),
                                opaque_xml: Vec::new(),
                            });
                        }
                    } else {
                        runs.retain(|r| {
                            if r.kind == EditRunKind::Text {
                                false
                            } else {
                                if r.opaque_xml.iter().any(|b| !b.is_ascii_whitespace()) {
                                    keep = true;
                                }
                                true
                            }
                        });
                    }
                    if keep {
                        let para = EditBlock {
                            id: 0,
                            section_id: 0,
                            kind: EditBlockKind::Paragraph,
                            props,
                            runs,
                            opaque_xml,
                            table: None,
                            image: None,
                        };
                        write_paragraph(&mut out, &x, &para, None, None)?;
                    }
                } else {
                    xml_raw(&mut out, &x, Some(i));
                }
                at = x.spans[i].end;
            }
            ci = cn.next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[root].close]);
        let ns = xml_ns(&x);
        for line in lines {
            write_story_new_para(&mut out, ns, line);
        }
        xml_end(&mut out, &x, Some(root), tag);
        out.extend_from_slice(&x.bytes[x.spans[root].end..]);
    } else {
        out.extend_from_slice(format!("<w:{tag} xmlns:w=\"{word_ns}\">").as_bytes());
        for line in lines {
            write_story_new_para(&mut out, word_ns, line);
        }
        out.extend_from_slice(format!("</w:{tag}>").as_bytes());
    }
    Ok(out)
}

fn write_story_new_para(out: &mut Vec<u8>, ns: &str, text: &str) {
    out.extend_from_slice(
        format!("<w:p xmlns:w=\"{ns}\"><w:r><w:t xml:space=\"preserve\">").as_bytes(),
    );
    escape_xml(out, text.as_bytes());
    out.extend_from_slice(b"</w:t></w:r></w:p>");
}

fn settings_after_even(node: &exreader_core::document::DocNode) -> bool {
    const LATER: &str = "|bookFoldRevPrinting|bookFoldPrinting|bookFoldPrintingSheets|drawingGridHorizontalSpacing|drawingGridVerticalSpacing|displayHorizontalDrawingGridEvery|displayVerticalDrawingGridEvery|doNotUseMarginsForDrawingGridOrigin|drawingGridHorizontalOrigin|drawingGridVerticalOrigin|doNotShadeFormData|noPunctuationKerning|characterSpacingControl|printTwoOnOne|strictFirstAndLastChars|noLineBreaksAfter|noLineBreaksBefore|savePreviewPicture|doNotValidateAgainstSchema|saveInvalidXml|ignoreMixedContent|alwaysShowPlaceholderText|doNotDemarcateInvalidXml|saveXmlDataOnly|useXSLTWhenSaving|saveThroughXslt|showXMLTags|alwaysMergeEmptyNamespace|updateFields|hdrShapeDefaults|footnotePr|endnotePr|compat|docVars|rsids|mathPr|uiCompat97To2003|attachedSchema|themeFontLang|clrSchemeMapping|doNotIncludeSubdocsInStats|doNotAutoCompressPictures|forceUpgrade|captions|readModeInkLockDown|smartTagType|schemaLibrary|shapeDefaults|doNotEmbedSmartTags|decimalSymbol|listSeparator|docId|discardImageEditingData|defaultImageDpi|conflictMode|chartTrackingRefBased|";
    let Some(local) = node
        .name
        .as_deref()
        .and_then(|n| n.rsplit_once('|'))
        .map(|x| x.1)
    else {
        return false;
    };
    if local.len() > 124 {
        return false;
    }
    let needle = format!("|{local}|");
    LATER.contains(&needle)
}

fn decode_blocks(x: &SourceXml) -> Result<(Vec<EditSection>, Vec<EditBlock>)> {
    let (Some(tree), Some(body)) = (x.tree.as_ref(), x.body) else {
        return Err(Error::format("DOCX missing w:body"));
    };
    let mut sections: Vec<EditSection> = Vec::new();
    let mut blocks: Vec<EditBlock> = Vec::new();
    let mut start = 0usize;
    let mut at = x.spans[body].open;
    let mut ci = tree.nodes[body].first_child;
    while let Some(i) = ci {
        let cn = &tree.nodes[i];
        if cn.name.is_none() {
            ci = cn.next_sibling;
            continue;
        }
        let sp = x.spans[i];
        if sp.start > at {
            blocks.push(EditBlock {
                id: 0,
                section_id: 0,
                kind: EditBlockKind::OpaqueBlock,
                props: EditParaProps::default(),
                runs: Vec::new(),
                opaque_xml: x.bytes[at..sp.start].to_vec(),
                table: None,
                image: None,
            });
        }
        at = sp.end;
        let mut sec = None;
        if is_word(cn, "sectPr") {
            sec = Some(i);
        } else {
            let is_p = is_word(cn, "p");
            let is_tbl = is_word(cn, "tbl");
            let kind = if is_p {
                EditBlockKind::Paragraph
            } else if is_tbl {
                EditBlockKind::Table
            } else {
                EditBlockKind::OpaqueBlock
            };
            let mut block = EditBlock {
                id: 0,
                section_id: 0,
                kind,
                props: EditParaProps::default(),
                runs: Vec::new(),
                opaque_xml: x.bytes[sp.start..sp.end].to_vec(),
                table: None,
                image: None,
            };
            if is_p {
                let pr = xml_child(x, Some(i), "pPr");
                block.props = decode_para_props(x, pr);
                block.runs = decode_runs(x, i);
                sec = xml_child(x, pr, "sectPr");
            } else if is_tbl {
                block.table = decode_table(x, i);
            }
            blocks.push(block);
        }
        if let Some(sect_n) = sec {
            let mut s = decode_section_props(x, Some(sect_n));
            s.id = sections.len() as u64 + 1;
            sections.push(s);
            let sid = sections.len() as u64;
            for b in &mut blocks[start..] {
                b.section_id = sid;
            }
            start = blocks.len();
        }
        ci = cn.next_sibling;
    }
    if sections.is_empty() || start < blocks.len() {
        let mut s = decode_section_props(x, None);
        s.id = sections.len() as u64 + 1;
        sections.push(s);
        let sid = sections.len() as u64;
        for b in &mut blocks[start..] {
            b.section_id = sid;
        }
    }
    if x.spans[body].close > at {
        blocks.push(EditBlock {
            id: 0,
            section_id: sections.len() as u64,
            kind: EditBlockKind::OpaqueBlock,
            props: EditParaProps::default(),
            runs: Vec::new(),
            opaque_xml: x.bytes[at..x.spans[body].close].to_vec(),
            table: None,
            image: None,
        });
    }
    Ok((sections, blocks))
}

fn reference_slot(node: &exreader_core::document::DocNode) -> Option<usize> {
    let kind = if is_word(node, "headerReference") {
        0
    } else if is_word(node, "footerReference") {
        3
    } else {
        return None;
    };
    match wa(node, "type") {
        None | Some("default") => Some(kind),
        Some("first") => Some(kind + 1),
        Some("even") => Some(kind + 2),
        _ => None,
    }
}

fn write_reference(out: &mut Vec<u8>, x: &SourceXml, n: Option<usize>, slot: usize, id: &str) {
    const TYPES: [&str; 3] = ["default", "first", "even"];
    if id.is_empty() {
        return;
    }
    xml_attrs(
        out,
        x,
        n,
        if slot < 3 {
            "headerReference"
        } else {
            "footerReference"
        },
        &[
            AttrEdit {
                key: "type",
                value: Some(TYPES[slot % 3]),
            },
            AttrEdit {
                key: "r:id",
                value: Some(id),
            },
        ],
    );
}

fn missing_references(
    out: &mut Vec<u8>,
    x: &SourceXml,
    s: &EditSection,
    seen: u32,
    kind: usize,
    header: bool,
) {
    for i in 0..3usize {
        if (seen & (1u32 << (kind * 3 + i))) == 0 {
            let mut id = if kind != 0 {
                s.footer_refs[i].as_str()
            } else {
                s.header_refs[i].as_str()
            };
            if id.is_empty() && kind == 0 && i == 0 && header {
                id = "exrHeader";
            }
            write_reference(out, x, None, kind * 3 + i, id);
        }
    }
}

fn write_section_xml(
    out: &mut Vec<u8>,
    x: &SourceXml,
    n: Option<usize>,
    s: &EditSection,
    header: bool,
    first: i8,
) {
    let mut old = decode_section_props(x, n);
    old.id = s.id;
    if let (Some(node), true) = (n, first < 0 && old == *s) {
        if x.tree.as_ref().unwrap().nodes[node].parent == x.body {
            xml_raw(out, x, n);
        } else {
            section_start(out, x, n);
            out.extend_from_slice(&x.bytes[x.spans[node].open..x.spans[node].close]);
            xml_end(out, x, n, "sectPr");
        }
        return;
    }
    let width = s.page_width.to_string();
    let height = s.page_height.to_string();
    let top = s.margin_top.to_string();
    let right = s.margin_right.to_string();
    let bottom = s.margin_bottom.to_string();
    let left = s.margin_left.to_string();
    let hdr = s.header_distance.to_string();
    let ftr = s.footer_distance.to_string();
    let sz = [
        AttrEdit {
            key: "w",
            value: Some(&width),
        },
        AttrEdit {
            key: "h",
            value: Some(&height),
        },
        AttrEdit {
            key: "orient",
            value: s.landscape.then_some("landscape"),
        },
    ];
    let mar = [
        AttrEdit {
            key: "top",
            value: Some(&top),
        },
        AttrEdit {
            key: "right",
            value: Some(&right),
        },
        AttrEdit {
            key: "bottom",
            value: Some(&bottom),
        },
        AttrEdit {
            key: "left",
            value: Some(&left),
        },
        AttrEdit {
            key: "header",
            value: Some(&hdr),
        },
        AttrEdit {
            key: "footer",
            value: Some(&ftr),
        },
    ];
    section_start(out, x, n);
    let mut seen = 0u32;
    let mut emitted = 0usize;
    let mut size_seen = false;
    let mut margin_seen = false;
    let mut title_seen = false;
    if let (Some(node), Some(tree)) = (n, x.tree.as_ref()) {
        let mut ci = tree.nodes[node].first_child;
        while let Some(i) = ci {
            if let Some(slot) = reference_slot(&tree.nodes[i]) {
                seen |= 1u32 << slot;
            }
            ci = tree.nodes[i].next_sibling;
        }
        let mut at = x.spans[node].open;
        let mut ci = tree.nodes[node].first_child;
        while let Some(i) = ci {
            let cn = &tree.nodes[i];
            if cn.name.is_some() {
                let slot = reference_slot(cn);
                let rank = cn
                    .name
                    .as_deref()
                    .and_then(|nm| nm.rsplit_once('|'))
                    .filter(|&(_, local)| is_word(cn, local))
                    .map_or(-1, |(_, local)| property_rank(local, 2));
                let kind = if is_word(cn, "headerReference") {
                    0
                } else if is_word(cn, "footerReference") {
                    1
                } else {
                    2
                };
                while emitted < kind {
                    missing_references(out, x, s, seen, emitted, false);
                    emitted += 1;
                }
                out.extend_from_slice(&x.bytes[at..x.spans[i].start]);
                if !size_seen
                    && xml_child(x, n, "pgSz").is_none()
                    && rank > property_rank("pgSz", 2)
                {
                    xml_attrs(out, x, None, "pgSz", &sz);
                    size_seen = true;
                }
                if !margin_seen
                    && xml_child(x, n, "pgMar").is_none()
                    && rank > property_rank("pgMar", 2)
                {
                    xml_attrs(out, x, None, "pgMar", &mar);
                    margin_seen = true;
                }
                if first > 0
                    && !title_seen
                    && xml_child(x, n, "titlePg").is_none()
                    && rank > property_rank("titlePg", 2)
                {
                    scalar(out, x, None, "titlePg", "1");
                    title_seen = true;
                }
                if let Some(sl) = slot {
                    let id = if sl < 3 {
                        &s.header_refs[sl]
                    } else {
                        &s.footer_refs[sl - 3]
                    };
                    let prev = if sl < 3 {
                        &old.header_refs[sl]
                    } else {
                        &old.footer_refs[sl - 3]
                    };
                    if id == prev {
                        xml_raw(out, x, Some(i));
                    } else {
                        write_reference(out, x, Some(i), sl, id);
                    }
                } else if is_word(cn, "pgSz") {
                    xml_attrs(out, x, Some(i), "pgSz", &sz);
                    size_seen = true;
                } else if is_word(cn, "pgMar") {
                    xml_attrs(out, x, Some(i), "pgMar", &mar);
                    margin_seen = true;
                } else if first >= 0 && is_word(cn, "titlePg") {
                    if first != 0 {
                        scalar(out, x, Some(i), "titlePg", "1");
                    }
                    title_seen = true;
                } else {
                    xml_raw(out, x, Some(i));
                }
                at = x.spans[i].end;
            }
            ci = cn.next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[node].close]);
    }
    while emitted < 2 {
        missing_references(out, x, s, seen, emitted, header);
        emitted += 1;
    }
    if !size_seen {
        xml_attrs(out, x, None, "pgSz", &sz);
    }
    if !margin_seen {
        xml_attrs(out, x, None, "pgMar", &mar);
    }
    if first > 0 && !title_seen {
        scalar(out, x, None, "titlePg", "1");
    }
    xml_end(out, x, n, "sectPr");
}

/// Durably write `bytes` to `output`, refusing to overwrite `source_path`.
///
/// Writes to a sibling temporary file, calls `sync_all`, and renames into place
/// (removing the temp file on failure).
pub fn write_durable_file(output: &Path, source_path: Option<&Path>, bytes: &[u8]) -> Result<()> {
    if let Some(src) = source_path {
        if src == output {
            return Err(Error::argument("Output path must differ from input path"));
        }
        if let Ok(src_abs) = std::fs::canonicalize(src) {
            if output.exists()
                && let Ok(out_abs) = std::fs::canonicalize(output)
                && out_abs == src_abs
            {
                return Err(Error::argument("Output path must differ from input path"));
            }
            if let (Some(parent), Some(fname)) = (output.parent(), output.file_name())
                && !parent.as_os_str().is_empty()
                && let Ok(parent_abs) = std::fs::canonicalize(parent)
                && parent_abs.join(fname) == src_abs
            {
                return Err(Error::argument("Output path must differ from input path"));
            }
        }
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let stem = output
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("exreader-out");
    let temp = parent.join(format!(".{stem}.{pid}.{seq}.tmp"));
    let write_res = (|| -> Result<()> {
        let mut f: File = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| Error::io(format!("Cannot create temp file: {e}")))?;
        f.write_all(bytes)
            .map_err(|e| Error::io(format!("Cannot write temp file: {e}")))?;
        f.sync_all()
            .map_err(|e| Error::io(format!("Cannot sync temp file: {e}")))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    if output.exists() {
        #[cfg(windows)]
        {
            let backup = parent.join(format!(".{stem}.{pid}.{seq}.bak"));
            let _ = std::fs::remove_file(&backup);
            std::fs::rename(output, &backup).map_err(|e| {
                let _ = std::fs::remove_file(&temp);
                Error::io(format!("Cannot prepare output replacement: {e}"))
            })?;
            if let Err(e) = std::fs::rename(&temp, output) {
                let _ = std::fs::rename(&backup, output);
                let _ = std::fs::remove_file(&temp);
                return Err(Error::io(format!("Cannot finalize output file: {e}")));
            }
            let _ = std::fs::remove_file(&backup);
        }
        #[cfg(not(windows))]
        {
            if let Err(e) = std::fs::rename(&temp, output) {
                let _ = std::fs::remove_file(&temp);
                return Err(Error::io(format!("Cannot finalize output file: {e}")));
            }
        }
    } else if let Err(e) = std::fs::rename(&temp, output) {
        let _ = std::fs::remove_file(&temp);
        return Err(Error::io(format!("Cannot finalize output file: {e}")));
    }
    Ok(())
}
