// SPDX-License-Identifier: MIT

//! Editable DOCX footnote decoding, preparation, reference writing, and OPC
//! packaging mirroring `src/docx_edit_footnote_io.c`.

use std::sync::Arc;

use exreader_core::error::{Error, Result};
use zip::ZipWriter;

use super::image::{ImageOutput, package_images};
use super::xml_util::{
    AttrEdit, CT_NS, R, REL_NS, RS, SourceXml, WS, escape_xml, is_word, parse_source_xml,
    part_named, rel_path_for, resolve_target, scalar, wa, xml_attrs, xml_child, xml_end,
    xml_locate, xml_ns, xml_raw, xml_start,
};
use super::{
    EDIT_CELL_OPAQUE, EditBlock, EditDocument, EditFootnote, EditPart, EditRun, EditRunKind,
};

const NOTE_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml";

fn is_footnote_rel_type(ty: Option<&str>) -> bool {
    ty.is_some_and(|t| t == format!("{R}/footnotes") || t == format!("{RS}/footnotes"))
}

fn open_notes(parts: &[EditPart], main: &str) -> Result<(Option<SourceXml>, String)> {
    let dir = match main.rfind('/') {
        Some(pos) => &main[..=pos],
        None => "",
    };
    let mut path = format!("{dir}footnotes.xml");
    let rp = rel_path_for(main).ok_or_else(|| Error::limit("Relationship path too long"))?;
    if let Some(p) = part_named(parts, &rp) {
        let rels = parse_source_xml(&p.data, "Relationships")?;
        if let Some(tree) = rels.tree.as_ref() {
            for n in &tree.nodes {
                if is_footnote_rel_type(n.attribute("Type")) {
                    let target = n
                        .attribute("Target")
                        .ok_or_else(|| Error::format("Invalid footnotes relationship target"))?;
                    if n.attribute("TargetMode") == Some("External") {
                        return Err(Error::format("External footnotes part unsupported"));
                    }
                    path = resolve_target(main, target)
                        .ok_or_else(|| Error::format("Invalid footnotes relationship target"))?;
                    break;
                }
            }
        }
    }
    let notes = match part_named(parts, &path) {
        Some(p) => Some(parse_source_xml(&p.data, "footnotes")?),
        None => None,
    };
    Ok((notes, path))
}

fn reference_node(x: &SourceXml, r: usize) -> Option<usize> {
    let tree = x.tree.as_ref()?;
    if !is_word(&tree.nodes[r], "r") {
        return None;
    }
    let mut found = None;
    let mut ci = tree.nodes[r].first_child;
    while let Some(i) = ci {
        let cn = &tree.nodes[i];
        if cn.name.is_some() {
            if is_word(cn, "footnoteReference") && found.is_none() {
                found = Some(i);
            } else if !is_word(cn, "rPr") {
                return None;
            }
        }
        ci = cn.next_sibling;
    }
    found
}

fn find_note_node(notes: Option<&SourceXml>, id: Option<&str>) -> Option<usize> {
    let notes = notes?;
    let id = id?;
    let (tree, root) = (notes.tree.as_ref()?, notes.root?);
    let mut ci = tree.nodes[root].first_child;
    while let Some(i) = ci {
        let n = &tree.nodes[i];
        if is_word(n, "footnote") && wa(n, "id") == Some(id) {
            return Some(i);
        }
        ci = n.next_sibling;
    }
    None
}

fn extract_note_text(x: &SourceXml, n: usize, out: &mut String, para_count: &mut usize) {
    let Some(tree) = x.tree.as_ref() else {
        return;
    };
    let node = &tree.nodes[n];
    if is_word(node, "p") {
        if *para_count > 0 {
            out.push('\n');
        }
        *para_count += 1;
    }
    if is_word(node, "t") {
        let mut ci = node.first_child;
        while let Some(i) = ci {
            if let Some(s) = tree.nodes[i].text.as_deref() {
                out.push_str(s);
            }
            ci = tree.nodes[i].next_sibling;
        }
        return;
    }
    if is_word(node, "tab") {
        out.push('\t');
        return;
    }
    if is_word(node, "br") || is_word(node, "cr") {
        out.push('\n');
        return;
    }
    let mut ci = node.first_child;
    while let Some(i) = ci {
        extract_note_text(x, i, out, para_count);
        ci = tree.nodes[i].next_sibling;
    }
}

fn note_text_equals(notes: Option<&SourceXml>, node: Option<usize>, text: &str) -> bool {
    let (Some(nx), Some(n)) = (notes, node) else {
        return false;
    };
    let mut orig = String::new();
    let mut paras = 0usize;
    extract_note_text(nx, n, &mut orig, &mut paras);
    orig == text
}

fn decode_paragraphs(main: &SourceXml, notes: &SourceXml, blocks: &mut [EditBlock]) {
    let Some(mtree) = main.tree.as_ref() else {
        return;
    };
    for p in blocks.iter_mut() {
        for r in &mut p.runs {
            if r.kind != EditRunKind::OpaqueRun {
                continue;
            }
            let Some(n) = xml_locate(main, &r.opaque_xml, "r", None) else {
                continue;
            };
            let Some(ref_n) = reference_node(main, n) else {
                continue;
            };
            let id = wa(&mtree.nodes[ref_n], "id");
            let Some(note_n) = find_note_node(Some(notes), id) else {
                continue;
            };
            let mut text = String::new();
            let mut paras = 0usize;
            extract_note_text(notes, note_n, &mut text, &mut paras);
            r.kind = EditRunKind::Footnote;
            r.text = text;
        }
        if let Some(t) = p.table.as_mut() {
            for row in &mut t.rows {
                for cell in &mut row.cells {
                    decode_paragraphs(main, notes, &mut cell.blocks);
                    if cell.blocks.len() == 1
                        && cell.blocks[0].kind == super::EditBlockKind::Paragraph
                        && !cell.blocks[0].runs.iter().any(|r| {
                            r.kind == EditRunKind::OpaqueRun && r.opaque_xml.contains(&b'<')
                        })
                    {
                        cell.unsupported &= !EDIT_CELL_OPAQUE;
                    }
                }
            }
        }
    }
}

pub(crate) fn decode_footnotes(
    main: &SourceXml,
    parts: &[EditPart],
    path: &str,
    blocks: &mut [EditBlock],
) -> Result<()> {
    let (notes, _) = open_notes(parts, path)?;
    if let Some(n) = notes.as_ref() {
        decode_paragraphs(main, n, blocks);
    }
    Ok(())
}

fn is_source_paragraph_run(x: &SourceXml, r: usize) -> bool {
    let Some(tree) = x.tree.as_ref() else {
        return false;
    };
    let Some(p) = tree.nodes[r].parent else {
        return false;
    };
    if !is_word(&tree.nodes[p], "p") {
        return false;
    }
    let Some(parent) = tree.nodes[p].parent else {
        return false;
    };
    if Some(parent) == x.body {
        return true;
    }
    if !is_word(&tree.nodes[parent], "tc") {
        return false;
    }
    let Some(tr) = tree.nodes[parent].parent else {
        return false;
    };
    if !is_word(&tree.nodes[tr], "tr") {
        return false;
    }
    let Some(tbl) = tree.nodes[tr].parent else {
        return false;
    };
    is_word(&tree.nodes[tbl], "tbl") && tree.nodes[tbl].parent == x.body
}

fn old_note_for_run(main: &SourceXml, notes: Option<&SourceXml>, run: &EditRun) -> Option<usize> {
    let r = xml_locate(main, &run.opaque_xml, "r", None)?;
    let ref_n = reference_node(main, r)?;
    let id = wa(&main.tree.as_ref()?.nodes[ref_n], "id");
    find_note_node(notes, id)
}

fn emit_note_text(out: &mut Vec<u8>, text: &str) {
    let bytes = text.as_bytes();
    let mut at = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' || b == b'\t' {
            escape_xml(out, &bytes[at..i]);
            if b == b'\n' {
                out.extend_from_slice(b"</w:t><w:br/><w:t xml:space=\"preserve\">");
            } else {
                out.extend_from_slice(b"</w:t><w:tab/><w:t xml:space=\"preserve\">");
            }
            at = i + 1;
        }
    }
    escape_xml(out, &bytes[at..]);
}

fn emit_note(
    out: &mut Vec<u8>,
    notes: Option<&SourceXml>,
    old: Option<usize>,
    note: &EditFootnote,
    ns: &str,
) {
    let num = note.number.to_string();
    if let (Some(nx), Some(o)) = (notes, old)
        && note_text_equals(Some(nx), Some(o), &note.text)
    {
        xml_attrs(
            out,
            nx,
            Some(o),
            "footnote",
            &[AttrEdit {
                key: "id",
                value: Some(&num),
            }],
        );
        return;
    }
    out.extend_from_slice(
        format!(
            "<w:footnote xmlns:w=\"{ns}\" w:id=\"{num}\"><w:p><w:pPr><w:pStyle w:val=\"FootnoteText\"/></w:pPr><w:r><w:rPr><w:vertAlign w:val=\"superscript\"/></w:rPr><w:footnoteRef/></w:r><w:r><w:t xml:space=\"preserve\">"
        )
        .as_bytes(),
    );
    emit_note_text(out, &note.text);
    out.extend_from_slice(b"</w:t></w:r></w:p></w:footnote>");
}

pub(crate) struct FootnoteOutput {
    pub(crate) xml: Vec<u8>,
    pub(crate) part: String,
    pub(crate) relpart: String,
    pub(crate) changed: bool,
    pub(crate) strict: bool,
}

pub(crate) fn prepare_footnotes(
    doc: &EditDocument,
    main: &mut SourceXml,
    parts: &[EditPart],
    path: &str,
) -> Result<FootnoteOutput> {
    let (notes, note_part) = open_notes(parts, path)?;
    let relpart = rel_path_for(path).ok_or_else(|| Error::limit("Relationship path too long"))?;
    let strict = xml_ns(main) == WS;
    main.edit_doc = Some(super::xml_util::FootnoteLookupData::from_doc(doc));

    let n = doc.footnote_count();
    let mut old_count = 0usize;
    let mut j = 0usize;
    let mut same = true;
    if let Some(mtree) = main.tree.as_ref() {
        for i in 0..mtree.nodes.len() {
            let Some(ref_n) = reference_node(main, i) else {
                continue;
            };
            if !is_source_paragraph_run(main, i) {
                continue;
            }
            let old = find_note_node(notes.as_ref(), wa(&mtree.nodes[ref_n], "id"));
            if old.is_none() {
                continue;
            }
            old_count += 1;
            if j < n {
                let note = doc.footnote_at(j)?;
                j += 1;
                let p = doc.find_block(note.paragraph_id).unwrap();
                let run = &p.runs[note.run_index];
                let sp = main.spans[i];
                if run.opaque_xml != main.bytes[sp.start..sp.end]
                    || !note_text_equals(notes.as_ref(), old, &note.text)
                {
                    same = false;
                }
            } else {
                same = false;
            }
        }
    }
    if old_count != n {
        same = false;
    }
    if same {
        return Ok(FootnoteOutput {
            xml: Vec::new(),
            part: note_part,
            relpart,
            changed: false,
            strict,
        });
    }
    if let Some(mtree) = main.tree.as_ref() {
        for (i, node) in mtree.nodes.iter().enumerate() {
            if is_word(node, "footnoteReference") {
                let r = node.parent;
                if r.is_none_or(|ri| {
                    reference_node(main, ri) != Some(i) || !is_source_paragraph_run(main, ri)
                }) {
                    return Err(Error::unsupported(
                        "Cannot renumber compound or unmodelled footnote references",
                    ));
                }
            }
        }
    }
    main.footnotes_changed = true;
    let w_ns = xml_ns(main);
    let mut xml = Vec::new();
    if let (Some(nx), Some(ntree), Some(nroot)) = (
        notes.as_ref(),
        notes.as_ref().and_then(|v| v.tree.as_ref()),
        notes.as_ref().and_then(|v| v.root),
    ) {
        xml.extend_from_slice(&nx.bytes[..nx.spans[nroot].start]);
        xml_start(&mut xml, nx, Some(nroot), "footnotes");
        let mut at = nx.spans[nroot].open;
        let mut ci = ntree.nodes[nroot].first_child;
        while let Some(i) = ci {
            let cn = &ntree.nodes[i];
            if cn.name.is_some() {
                let ty = wa(cn, "type");
                let normal = is_word(cn, "footnote") && matches!(ty, None | Some("normal"));
                xml.extend_from_slice(&nx.bytes[at..nx.spans[i].start]);
                if !normal {
                    xml_raw(&mut xml, nx, Some(i));
                }
                at = nx.spans[i].end;
            }
            ci = cn.next_sibling;
        }
        xml.extend_from_slice(&nx.bytes[at..nx.spans[nroot].close]);
    } else {
        xml.extend_from_slice(
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:footnotes xmlns:w=\"{w_ns}\"><w:footnote w:type=\"separator\" w:id=\"-1\"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type=\"continuationSeparator\" w:id=\"0\"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>"
            )
            .as_bytes(),
        );
    }
    for i in 0..n {
        let note = doc.footnote_at(i)?;
        let p = doc.find_block(note.paragraph_id).unwrap();
        let old = old_note_for_run(main, notes.as_ref(), &p.runs[note.run_index]);
        emit_note(&mut xml, notes.as_ref(), old, &note, w_ns);
    }
    if let (Some(nx), Some(nroot)) = (notes.as_ref(), notes.as_ref().and_then(|v| v.root)) {
        xml_end(&mut xml, nx, Some(nroot), "footnotes");
        xml.extend_from_slice(&nx.bytes[nx.spans[nroot].end..]);
    } else {
        xml.extend_from_slice(b"</w:footnotes>");
    }
    Ok(FootnoteOutput {
        xml,
        part: note_part,
        relpart,
        changed: true,
        strict,
    })
}

fn write_reference_props(out: &mut Vec<u8>, x: &SourceXml, pr: Option<usize>) {
    xml_start(out, x, pr, "rPr");
    if let (Some(node), Some(tree)) = (pr, x.tree.as_ref()) {
        let mut at = x.spans[node].open;
        let mut i = tree.nodes[node].first_child;
        while let Some(idx) = i {
            let cn = &tree.nodes[idx];
            if cn.name.is_some() {
                out.extend_from_slice(&x.bytes[at..x.spans[idx].start]);
                if !is_word(cn, "vertAlign") {
                    xml_raw(out, x, Some(idx));
                }
                at = x.spans[idx].end;
            }
            i = cn.next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[node].close]);
    }
    scalar(out, x, None, "vertAlign", "superscript");
    xml_end(out, x, pr, "rPr");
}

pub(crate) fn write_footnote_reference(
    out: &mut Vec<u8>,
    x: &SourceXml,
    r: &EditRun,
    parent: Option<usize>,
) -> Result<()> {
    let n = xml_locate(x, &r.opaque_xml, "r", parent);
    let ref_n = n.and_then(|idx| reference_node(x, idx));
    if !x.footnotes_changed && ref_n.is_some() {
        xml_raw(out, x, n);
        return Ok(());
    }
    let Some(number) = x.edit_doc.as_ref().and_then(|d| d.number_for(r.id)) else {
        return Err(Error::argument("Footnote ID missing during export"));
    };
    let num_str = number.to_string();
    if let (Some(node), Some(rn), Some(tree)) = (n, ref_n, x.tree.as_ref()) {
        let pr = xml_child(x, Some(node), "rPr");
        xml_start(out, x, Some(node), "r");
        if pr.is_none() {
            write_reference_props(out, x, None);
        }
        let mut at = x.spans[node].open;
        let mut ci = tree.nodes[node].first_child;
        while let Some(idx) = ci {
            if tree.nodes[idx].name.is_some() {
                out.extend_from_slice(&x.bytes[at..x.spans[idx].start]);
                if Some(idx) == pr {
                    write_reference_props(out, x, pr);
                } else {
                    xml_attrs(
                        out,
                        x,
                        Some(rn),
                        "footnoteReference",
                        &[AttrEdit {
                            key: "id",
                            value: Some(&num_str),
                        }],
                    );
                }
                at = x.spans[idx].end;
            }
            ci = tree.nodes[idx].next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[node].close]);
        xml_end(out, x, Some(node), "r");
    } else {
        let w_ns = xml_ns(x);
        out.extend_from_slice(
            format!(
                "<w:r xmlns:w=\"{w_ns}\"><w:rPr><w:vertAlign w:val=\"superscript\"/></w:rPr><w:footnoteReference w:id=\"{num_str}\"/></w:r>"
            )
            .as_bytes(),
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn patch_package_xml(
    part: Option<&EditPart>,
    root_name: &str,
    ns: &str,
    entry_name: &str,
    is_types: bool,
    note_part: &str,
    rid: &str,
    target: &str,
    strict: bool,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(p) = part {
        let x = parse_source_xml(&p.data, root_name)?;
        let (Some(root), Some(tree)) = (x.root, x.tree.as_ref()) else {
            return Err(Error::format("Invalid package XML"));
        };
        out.extend_from_slice(&x.bytes[..x.spans[root].start]);
        xml_start(&mut out, &x, Some(root), root_name);
        let mut at = x.spans[root].open;
        let mut ci = tree.nodes[root].first_child;
        while let Some(i) = ci {
            let n = &tree.nodes[i];
            if n.name.is_some() {
                let drop = if is_types {
                    n.attribute("PartName")
                        .and_then(|s| s.strip_prefix('/'))
                        .is_some_and(|s| s == note_part)
                } else {
                    is_footnote_rel_type(n.attribute("Type"))
                };
                out.extend_from_slice(&x.bytes[at..x.spans[i].start]);
                if !drop {
                    xml_raw(&mut out, &x, Some(i));
                }
                at = x.spans[i].end;
            }
            ci = n.next_sibling;
        }
        out.extend_from_slice(&x.bytes[at..x.spans[root].close]);
        if is_types {
            out.extend_from_slice(format!("<{entry_name} xmlns=\"{ns}\" PartName=\"/").as_bytes());
            escape_xml(&mut out, note_part.as_bytes());
            out.extend_from_slice(format!("\" ContentType=\"{NOTE_TYPE}\"/>").as_bytes());
        } else {
            let r_base = if strict { RS } else { R };
            out.extend_from_slice(
                format!(
                    "<{entry_name} xmlns=\"{ns}\" Id=\"{rid}\" Type=\"{r_base}/footnotes\" Target=\""
                )
                .as_bytes(),
            );
            escape_xml(&mut out, target.as_bytes());
            out.extend_from_slice(b"\"/>");
        }
        xml_end(&mut out, &x, Some(root), root_name);
        out.extend_from_slice(&x.bytes[x.spans[root].end..]);
    } else {
        out.extend_from_slice(format!("<{root_name} xmlns=\"{ns}\">").as_bytes());
        if is_types {
            out.extend_from_slice(format!("<{entry_name} xmlns=\"{ns}\" PartName=\"/").as_bytes());
            escape_xml(&mut out, note_part.as_bytes());
            out.extend_from_slice(format!("\" ContentType=\"{NOTE_TYPE}\"/>").as_bytes());
        } else {
            let r_base = if strict { RS } else { R };
            out.extend_from_slice(
                format!(
                    "<{entry_name} xmlns=\"{ns}\" Id=\"{rid}\" Type=\"{r_base}/footnotes\" Target=\""
                )
                .as_bytes(),
            );
            escape_xml(&mut out, target.as_bytes());
            out.extend_from_slice(b"\"/>");
        }
        out.extend_from_slice(format!("</{root_name}>").as_bytes());
    }
    Ok(out)
}

fn replace_or_push_part(parts: &mut Vec<EditPart>, name: &str, data: Vec<u8>) {
    let arc: Arc<[u8]> = Arc::from(data);
    if let Some(p) = parts.iter_mut().find(|p| p.name == name) {
        p.data = arc;
    } else {
        parts.push(EditPart {
            id: 0,
            name: name.to_owned(),
            data: arc,
        });
    }
}

pub(crate) fn package_footnotes<W: std::io::Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    parts: &[EditPart],
    main: &str,
    new_xml: &[u8],
    images: &[ImageOutput],
    notes: &FootnoteOutput,
) -> Result<()> {
    if !notes.changed {
        return package_images(zip, parts, main, new_xml, images);
    }
    let rp = part_named(parts, &notes.relpart);
    let rels = match rp {
        Some(p) => Some(parse_source_xml(&p.data, "Relationships")?),
        None => None,
    };
    let mut suffix = 0u32;
    let rid = loop {
        let candidate = format!("exrFootnotes{suffix}");
        suffix += 1;
        let used = rels
            .as_ref()
            .and_then(|r| r.tree.as_ref())
            .is_some_and(|t| {
                t.nodes
                    .iter()
                    .any(|n| n.attribute("Id") == Some(&candidate))
            });
        if !used {
            break candidate;
        }
    };
    let dir = match main.rfind('/') {
        Some(pos) => &main[..=pos],
        None => "",
    };
    let target = if let Some(rel) = notes.part.strip_prefix(dir) {
        rel.to_owned()
    } else {
        format!("/{}", notes.part)
    };
    let rb = patch_package_xml(
        rp,
        "Relationships",
        REL_NS,
        "Relationship",
        false,
        &notes.part,
        &rid,
        &target,
        notes.strict,
    )?;
    let tb = patch_package_xml(
        part_named(parts, "[Content_Types].xml"),
        "Types",
        CT_NS,
        "Override",
        true,
        &notes.part,
        "",
        "",
        false,
    )?;
    let mut updated = parts.to_vec();
    replace_or_push_part(&mut updated, &notes.part, notes.xml.clone());
    replace_or_push_part(&mut updated, &notes.relpart, rb);
    replace_or_push_part(&mut updated, "[Content_Types].xml", tb);
    package_images(zip, &updated, main, new_xml, images)
}
