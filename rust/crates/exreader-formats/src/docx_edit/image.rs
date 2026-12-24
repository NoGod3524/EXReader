// SPDX-License-Identifier: MIT

//! Editable DOCX image insertion, deletion, anchor decoding, and OPC media
//! pruning mirroring `src/docx_edit_image.c`.

use std::io::{Cursor, Write};
use std::sync::Arc;

use exreader_core::error::{Error, Limits, Result};
use exreader_core::text::parse_decimal_prefix;
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, ImageFormat};
use zip::ZipWriter;

use super::xml_util::{
    A, AS, CT_NS, PIC, PICS, R, REL_NS, RS, SourceXml, VML, WP, WPS, WS, escape_xml, is_ns_local,
    is_word, main_part, parse_source_xml, part_named, rel_path_for, resolve_target, xml_attr,
    xml_end, xml_ns, xml_r_ns, xml_raw, xml_start,
};
use super::{
    CELL_PATCHED, CELL_REPLACED, EditBlock, EditBlockKind, EditDocument, EditImage,
    EditImageFormat, EditParaProps, EditPart, EditRun, EditRunKind,
};

const MAX_IMAGE_ENCODED_BYTES: usize = 32 * 1024 * 1024;
const MAX_IMAGE_DIM: u32 = 8_192;
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;

/// Detect supported editable image format from magic bytes (`exr_image_format_detect`).
pub(crate) fn detect_image_format(data: &[u8]) -> Option<EditImageFormat> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(EditImageFormat::Png)
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(EditImageFormat::Jpeg)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(EditImageFormat::Gif)
    } else if data.starts_with(b"BM") {
        Some(EditImageFormat::Bmp)
    } else {
        None
    }
}

/// Fully validate and decode image dimensions (frame 0 for GIF) without re-encoding.
pub(crate) fn validate_and_decode_image(data: &[u8], fmt: EditImageFormat) -> Result<(u32, u32)> {
    if data.len() > MAX_IMAGE_ENCODED_BYTES {
        return Err(Error::limit("Image payload exceeds 32 MiB limit"));
    }
    let (w, h) = match fmt {
        EditImageFormat::Gif => {
            let dec = GifDecoder::new(Cursor::new(data))
                .map_err(|e| Error::format(format!("Invalid GIF image: {e}")))?;
            let (w, h) = image::ImageDecoder::dimensions(&dec);
            check_dims(w, h)?;
            let mut frames = dec.into_frames();
            let first = frames
                .next()
                .ok_or_else(|| Error::format("GIF contains no frames"))?
                .map_err(|e| Error::format(format!("Damaged GIF frame 0: {e}")))?;
            let _ = first.buffer();
            (w, h)
        }
        EditImageFormat::Png => {
            let img = image::load_from_memory_with_format(data, ImageFormat::Png)
                .map_err(|e| Error::format(format!("Invalid PNG image: {e}")))?;
            check_dims(img.width(), img.height())?;
            (img.width(), img.height())
        }
        EditImageFormat::Jpeg => {
            let img = image::load_from_memory_with_format(data, ImageFormat::Jpeg)
                .map_err(|e| Error::format(format!("Invalid JPEG image: {e}")))?;
            check_dims(img.width(), img.height())?;
            (img.width(), img.height())
        }
        EditImageFormat::Bmp => {
            let img = image::load_from_memory_with_format(data, ImageFormat::Bmp)
                .map_err(|e| Error::format(format!("Invalid BMP image: {e}")))?;
            check_dims(img.width(), img.height())?;
            (img.width(), img.height())
        }
    };
    Ok((w, h))
}

fn check_dims(w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 {
        return Err(Error::format("Image has zero dimension"));
    }
    if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return Err(Error::limit("Image dimension exceeds 8192"));
    }
    if u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS {
        return Err(Error::limit("Image exceeds 16 million pixel limit"));
    }
    Ok(())
}

fn image_ext(fmt: EditImageFormat) -> &'static str {
    match fmt {
        EditImageFormat::Png => "png",
        EditImageFormat::Jpeg => "jpeg",
        EditImageFormat::Gif => "gif",
        EditImageFormat::Bmp => "bmp",
    }
}

fn image_mime(fmt: EditImageFormat) -> &'static str {
    match fmt {
        EditImageFormat::Png => "image/png",
        EditImageFormat::Jpeg => "image/jpeg",
        EditImageFormat::Gif => "image/gif",
        EditImageFormat::Bmp => "image/bmp",
    }
}

fn contains_image_ref(x: &SourceXml, n: usize) -> bool {
    let Some(tree) = x.tree.as_ref() else {
        return false;
    };
    let end = x.spans[n].end;
    for i in n + 1..tree.nodes.len() {
        if x.spans[i].start >= end {
            break;
        }
        let v = &tree.nodes[i];
        if is_ns_local(v, A, "blip")
            || is_ns_local(v, AS, "blip")
            || is_ns_local(v, VML, "imagedata")
        {
            return true;
        }
    }
    false
}

fn strip_image_from_run(x: &SourceXml, r: &EditRun) -> Option<Vec<u8>> {
    if r.kind != EditRunKind::OpaqueRun || r.opaque_xml.is_empty() {
        return None;
    }
    let tree = x.tree.as_ref()?;
    let n = tree.nodes.iter().enumerate().find_map(|(i, node)| {
        node.name.as_ref()?;
        let sp = x.spans[i];
        (sp.end.saturating_sub(sp.start) == r.opaque_xml.len()
            && &x.bytes[sp.start..sp.end] == r.opaque_xml.as_slice())
        .then_some(i)
    })?;
    let mut at = x.spans[n].start;
    let end = x.spans[n].end;
    let mut out = Vec::new();
    let mut found = false;
    for i in n..tree.nodes.len() {
        if x.spans[i].start >= end {
            break;
        }
        let node = &tree.nodes[i];
        if node.name.is_some()
            && x.spans[i].start >= at
            && (is_word(node, "drawing") || is_word(node, "pict"))
            && contains_image_ref(x, i)
        {
            out.extend_from_slice(&x.bytes[at..x.spans[i].start]);
            at = x.spans[i].end;
            found = true;
        }
    }
    if found {
        out.extend_from_slice(&x.bytes[at..end]);
        Some(out)
    } else {
        None
    }
}

fn strip_from_paragraph(x: &SourceXml, p: &EditBlock, id: u64) -> Option<EditBlock> {
    if p.kind != EditBlockKind::Paragraph {
        return None;
    }
    let mut changed = false;
    let mut new_runs = p.runs.clone();
    for r in &mut new_runs {
        if (p.id == id || r.id == id)
            && let Some(stripped) = strip_image_from_run(x, r)
        {
            r.opaque_xml = stripped;
            changed = true;
        }
    }
    if changed {
        let mut out = p.clone();
        out.runs = new_runs;
        Some(out)
    } else {
        None
    }
}

impl EditDocument {
    /// Insert a standalone image block after `after_id` (`0` prepends) (`exr_edit_insert_image`).
    ///
    /// Accepts PNG, JPEG, GIF (frame 0 validated, complete original bytes retained),
    /// and BMP payloads with finite positive dimensions in points (`12700 EMU = 1 pt`).
    pub fn insert_image(
        &mut self,
        after_id: u64,
        bytes: &[u8],
        width_pt: f64,
        height_pt: f64,
    ) -> Result<u64> {
        self.ready()?;
        let max_pt = f64::from(i32::MAX) / 12_700.0;
        if bytes.is_empty()
            || !width_pt.is_finite()
            || !height_pt.is_finite()
            || width_pt <= 0.0
            || height_pt <= 0.0
            || width_pt > max_pt
            || height_pt > max_pt
        {
            return Err(self.fail(Error::argument("Invalid image arguments")));
        }
        if bytes.len() as u64 > Limits::MAX_INPUT {
            return Err(self.fail(Error::limit("Image exceeds input limit")));
        }
        let Some(fmt) = detect_image_format(bytes) else {
            return Err(self.fail(Error::format("Unsupported image format")));
        };
        if let Err(err) = validate_and_decode_image(bytes, fmt) {
            return Err(self.fail(err));
        }
        let width_emu = (width_pt * 12_700.0).round() as i64;
        let height_emu = (height_pt * 12_700.0).round() as i64;
        if width_emu <= 0 || height_emu <= 0 {
            return Err(self.fail(Error::argument("Image dimensions round to zero EMU")));
        }
        let block = EditBlock {
            id: 0,
            section_id: 0,
            kind: EditBlockKind::Image,
            props: EditParaProps::default(),
            runs: Vec::new(),
            opaque_xml: Vec::new(),
            table: None,
            image: Some(EditImage {
                data: Arc::from(bytes.to_vec()),
                width_emu,
                height_emu,
                format: fmt,
                anchor_run_id: 0,
                anchor_offset: 0,
            }),
        };
        self.insert_top_block(after_id, block)
    }

    /// Delete an image block, an imported drawing anchor view, or strip image
    /// drawings from a paragraph/run ID (`exr_edit_delete_image`).
    pub fn delete_image(&mut self, image_id: u64) -> Result<()> {
        self.ready()?;
        if image_id == 0 {
            return Err(self.fail(Error::argument("Invalid image ID")));
        }
        if let Some(b) = self.find_block(image_id)
            && b.kind == EditBlockKind::Image
        {
            if b.image.as_ref().is_some_and(|im| im.anchor_run_id == 0) {
                return self.replace_top_block(image_id, None);
            }
            return self.delete_block(image_id);
        }
        let main =
            main_part(self.parts()).map_err(|_| self.fail(Error::argument("No main part")))?;
        let part_data = part_named(self.parts(), &main).map(|p| Arc::clone(&p.data));
        let Some(part_data) = part_data else {
            return Err(self.fail(Error::argument("Main part missing")));
        };
        let x = parse_source_xml(&part_data, "document").map_err(|e| self.fail(e))?;

        let count = self.block_count();
        for i in 0..count {
            let b = self.block_at(i).unwrap().clone();
            if let Some(updated) = strip_from_paragraph(&x, &b, image_id) {
                return self.replace_top_block(b.id, Some(updated));
            }
            if let Some(t) = b.table.as_ref() {
                for (ri, row) in t.rows.iter().enumerate() {
                    for (ci, cell) in row.cells.iter().enumerate() {
                        for (pi, p) in cell.blocks.iter().enumerate() {
                            if let Some(updated_p) = strip_from_paragraph(&x, p, image_id) {
                                let mut owner = b;
                                let c = &mut owner.table.as_mut().unwrap().rows[ri].cells[ci];
                                c.blocks[pi] = updated_p;
                                if (c.changed & CELL_REPLACED) == 0 {
                                    c.changed |= CELL_PATCHED;
                                }
                                return self.replace_top_block(owner.id, Some(owner));
                            }
                        }
                    }
                }
            }
        }
        Err(self.fail(Error::argument("Image or drawing not found")))
    }
}

fn parse_emu(s: Option<&str>) -> i64 {
    let Some(s) = s else {
        return 0;
    };
    if s.is_empty() || s.len() > 18 {
        return 0;
    }
    s.parse::<i64>().ok().filter(|&v| v > 0).unwrap_or(0)
}

fn parse_vml_size(style: Option<&str>, key: &str) -> i64 {
    let Some(mut rest) = style else { return 0 };
    while !rest.is_empty() {
        rest = rest.trim_start_matches([' ', '\t', ';']);
        let Some(colon) = rest.find(':') else {
            break;
        };
        let prop = &rest[..colon];
        let after_colon = &rest[colon + 1..];
        if prop == key {
            if let Some((val, consumed)) = parse_decimal_prefix(after_colon) {
                let unit = after_colon[consumed..].trim_start_matches(' ');
                let scale = if unit.starts_with("pt") {
                    12_700.0
                } else if unit.starts_with("px") {
                    9_525.0
                } else if unit.starts_with("in") {
                    914_400.0
                } else if unit.starts_with("cm") {
                    360_000.0
                } else if unit.starts_with("mm") {
                    36_000.0
                } else if unit.starts_with("pc") {
                    152_400.0
                } else {
                    0.0
                };
                if val.is_finite() && val > 0.0 && scale > 0.0 && val * scale < i64::MAX as f64 {
                    return (val * scale).round() as i64;
                }
            }
            return 0;
        }
        rest = match after_colon.find(';') {
            Some(semi) => &after_colon[semi + 1..],
            None => break,
        };
    }
    0
}

#[derive(Clone, Copy, Default)]
enum MediaCheck {
    #[default]
    Unchecked,
    Ok(u32, u32),
    Bad,
}

fn assign_source_ids(b: &mut EditBlock, next: &mut u64) {
    b.id = *next;
    *next += 1;
    for r in &mut b.runs {
        r.id = *next;
        *next += 1;
    }
    if let Some(t) = b.table.as_mut() {
        for row in &mut t.rows {
            row.id = *next;
            *next += 1;
            for c in &mut row.cells {
                c.id = *next;
                *next += 1;
                for p in &mut c.blocks {
                    assign_source_ids(p, next);
                }
            }
        }
    }
}

fn decode_paragraph_images(
    x: &SourceXml,
    rels: Option<&SourceXml>,
    parts: &[EditPart],
    main: &str,
    p: &EditBlock,
    checks: &mut [MediaCheck],
    out: &mut Vec<EditBlock>,
) {
    let Some(tree) = x.tree.as_ref() else {
        return;
    };
    for run in &p.runs {
        if run.kind != EditRunKind::OpaqueRun || !run.opaque_xml.contains(&b'<') {
            continue;
        }
        let Some(start) = tree.nodes.iter().enumerate().find_map(|(i, n)| {
            n.name.as_ref()?;
            let sp = x.spans[i];
            (sp.end.saturating_sub(sp.start) == run.opaque_xml.len()
                && &x.bytes[sp.start..sp.end] == run.opaque_xml.as_slice())
            .then_some(i)
        }) else {
            continue;
        };
        let run_end = x.spans[start].end;
        for n in start..tree.nodes.len() {
            if x.spans[n].start >= run_end {
                break;
            }
            if !is_word(&tree.nodes[n], "drawing") && !is_word(&tree.nodes[n], "pict") {
                continue;
            }
            let elem_end = x.spans[n].end;
            let mut rid: Option<&str> = None;
            let mut refs = 0usize;
            let mut width_emu = 0i64;
            let mut height_emu = 0i64;
            for j in n + 1..tree.nodes.len() {
                if x.spans[j].start >= elem_end {
                    break;
                }
                let v = &tree.nodes[j];
                if is_ns_local(v, A, "blip") || is_ns_local(v, AS, "blip") {
                    rid = xml_attr(v, R, Some(RS), "embed");
                    refs += 1;
                }
                if is_ns_local(v, VML, "imagedata") {
                    rid = xml_attr(v, R, Some(RS), "id");
                    refs += 1;
                }
                if is_ns_local(v, WP, "extent") || is_ns_local(v, WPS, "extent") {
                    width_emu = parse_emu(v.attribute("cx"));
                    height_emu = parse_emu(v.attribute("cy"));
                }
                if is_ns_local(v, VML, "shape") {
                    let style = v.attribute("style");
                    width_emu = parse_vml_size(style, "width");
                    height_emu = parse_vml_size(style, "height");
                }
            }
            let (Some(rid), Some(rels_xml)) = (rid, rels) else {
                continue;
            };
            if refs != 1 {
                continue;
            }
            let Some(rel_tree) = rels_xml.tree.as_ref() else {
                continue;
            };
            let mut media_idx: Option<usize> = None;
            for v in &rel_tree.nodes {
                if is_ns_local(v, REL_NS, "Relationship")
                    && v.attribute("Id") == Some(rid)
                    && let Some(ty) = v.attribute("Type")
                    && (ty == format!("{R}/image") || ty == format!("{RS}/image"))
                    && let Some(target) = v.attribute("Target")
                    && v.attribute("TargetMode") != Some("External")
                    && let Some(resolved) = resolve_target(main, target)
                {
                    media_idx = parts.iter().position(|pt| pt.name == resolved);
                }
            }
            let Some(mi) = media_idx else {
                continue;
            };
            let media = &parts[mi];
            let Some(fmt) = detect_image_format(&media.data) else {
                continue;
            };
            let (pw, ph) = match checks[mi] {
                MediaCheck::Unchecked => {
                    if let Ok((w, h)) = validate_and_decode_image(&media.data, fmt) {
                        checks[mi] = MediaCheck::Ok(w, h);
                        (w, h)
                    } else {
                        checks[mi] = MediaCheck::Bad;
                        continue;
                    }
                }
                MediaCheck::Ok(w, h) => (w, h),
                MediaCheck::Bad => continue,
            };
            if width_emu == 0 {
                width_emu = i64::from(pw) * 9_525;
            }
            if height_emu == 0 {
                height_emu = i64::from(ph) * 9_525;
            }
            out.push(EditBlock {
                id: 0,
                section_id: p.section_id,
                kind: EditBlockKind::Image,
                props: EditParaProps::default(),
                runs: Vec::new(),
                opaque_xml: x.bytes[x.spans[n].start..x.spans[n].end].to_vec(),
                table: None,
                image: Some(EditImage {
                    data: Arc::clone(&media.data),
                    width_emu,
                    height_emu,
                    format: fmt,
                    anchor_run_id: run.id,
                    anchor_offset: x.spans[n].start - x.spans[start].start,
                }),
            });
        }
    }
}

fn decode_owner_images(
    x: &SourceXml,
    rels: Option<&SourceXml>,
    parts: &[EditPart],
    main: &str,
    b: &EditBlock,
    checks: &mut [MediaCheck],
    out: &mut Vec<EditBlock>,
) {
    if b.kind == EditBlockKind::Paragraph {
        decode_paragraph_images(x, rels, parts, main, b, checks, out);
    } else if let Some(t) = b.table.as_ref() {
        for row in &t.rows {
            for c in &row.cells {
                for p in &c.blocks {
                    let mut scoped = p.clone();
                    scoped.section_id = b.section_id;
                    decode_owner_images(x, rels, parts, main, &scoped, checks, out);
                }
            }
        }
    }
}

pub(crate) fn decode_images(
    x: &SourceXml,
    parts: &[EditPart],
    main: &str,
    blocks: &mut Vec<EditBlock>,
    sections: usize,
) -> Result<()> {
    let rp = rel_path_for(main).ok_or_else(|| Error::limit("Relationship path too long"))?;
    let rels = match part_named(parts, &rp) {
        Some(p) => Some(parse_source_xml(&p.data, "Relationships")?),
        None => None,
    };
    let mut next_id = sections as u64 + 1;
    for b in blocks.iter_mut() {
        assign_source_ids(b, &mut next_id);
    }
    let mut checks = vec![MediaCheck::Unchecked; parts.len()];
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks.drain(..) {
        let mut anchors = Vec::new();
        decode_owner_images(x, rels.as_ref(), parts, main, &b, &mut checks, &mut anchors);
        out.push(b);
        out.extend(anchors);
    }
    *blocks = out;
    Ok(())
}

pub(crate) struct ImageOutput {
    pub(crate) width_emu: i64,
    pub(crate) height_emu: i64,
    pub(crate) format: EditImageFormat,
    pub(crate) data: Arc<[u8]>,
    pub(crate) part: String,
    pub(crate) target: String,
    pub(crate) rid: String,
    pub(crate) drawing_id: u32,
}

fn rel_id_exists(rels: Option<&SourceXml>, id: &str) -> bool {
    let Some(tree) = rels.and_then(|r| r.tree.as_ref()) else {
        return false;
    };
    tree.nodes.iter().any(|n| n.attribute("Id") == Some(id))
}

pub(crate) fn prepare_images(
    doc: &EditDocument,
    main: &str,
    x: &SourceXml,
) -> Result<Vec<ImageOutput>> {
    let parts = doc.parts();
    let rp = rel_path_for(main).ok_or_else(|| Error::limit("Relationship path too long"))?;
    let rels = match part_named(parts, &rp) {
        Some(p) => Some(parse_source_xml(&p.data, "Relationships")?),
        None => None,
    };
    let mut drawing_id = 0u32;
    if let Some(tree) = x.tree.as_ref() {
        for n in &tree.nodes {
            if (is_ns_local(n, WP, "docPr") || is_ns_local(n, WPS, "docPr"))
                && let Some(v) = n.attribute("id")
                && let Ok(parsed) = v.parse::<u64>()
                && u32::try_from(parsed).is_ok()
                && (parsed as u32) > drawing_id
            {
                drawing_id = parsed as u32;
            }
        }
    }
    let dir = match main.rfind('/') {
        Some(pos) => &main[..=pos],
        None => "",
    };
    let mut out = Vec::new();
    for i in 0..doc.block_count() {
        let b = doc.block_at(i).unwrap();
        let Some(im) = b.image.as_ref() else {
            continue;
        };
        if im.anchor_run_id != 0 {
            continue;
        }
        if drawing_id == u32::MAX {
            return Err(Error::limit("DOCX drawing ID space exhausted"));
        }
        drawing_id += 1;
        let mut suffix = 0u32;
        let (target, part) = loop {
            let t = format!("media/exr-image-{}-{suffix}.{}", b.id, image_ext(im.format));
            let p = format!("{dir}{t}");
            if p.len() >= 2048 {
                return Err(Error::limit("DOCX image part path too long"));
            }
            if part_named(parts, &p).is_none() {
                break (t, p);
            }
            suffix += 1;
        };
        let mut r_suffix = 0u32;
        let rid = loop {
            let candidate = format!("exrImage{}_{r_suffix}", b.id);
            if !rel_id_exists(rels.as_ref(), &candidate) {
                break candidate;
            }
            r_suffix += 1;
        };
        out.push(ImageOutput {
            width_emu: im.width_emu,
            height_emu: im.height_emu,
            format: im.format,
            data: Arc::clone(&im.data),
            part,
            target,
            rid,
            drawing_id,
        });
    }
    Ok(out)
}

pub(crate) fn write_image(out: &mut Vec<u8>, x: &SourceXml, im: &ImageOutput) {
    let w_ns = xml_ns(x);
    let strict = w_ns == WS;
    let r_ns = if strict { RS } else { R };
    let wp_ns = if strict { WPS } else { WP };
    let a_ns = if strict { AS } else { A };
    let pic_ns = if strict { PICS } else { PIC };
    let xml = format!(
        "<w:p xmlns:w=\"{w_ns}\" xmlns:r=\"{r_ns}\" xmlns:wp=\"{wp_ns}\" xmlns:a=\"{a_ns}\" xmlns:pic=\"{pic_ns}\"><w:pPr><w:spacing w:line=\"480\" w:lineRule=\"auto\"/></w:pPr><w:r><w:drawing><wp:inline><wp:extent cx=\"{}\" cy=\"{}\"/><wp:docPr id=\"{}\" name=\"Image {}\"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri=\"{pic_ns}\"><pic:pic><pic:nvPicPr><pic:cNvPr id=\"0\" name=\"image\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>",
        im.width_emu,
        im.height_emu,
        im.drawing_id,
        im.drawing_id,
        im.rid,
        im.width_emu,
        im.height_emu,
    );
    out.extend_from_slice(xml.as_bytes());
}

fn is_rid_referenced(x: &SourceXml, id: &str) -> bool {
    let Some(tree) = x.tree.as_ref() else {
        return false;
    };
    let r_pfx = format!("{R}|");
    let rs_pfx = format!("{RS}|");
    for n in &tree.nodes {
        for a in &n.attributes {
            if (a.name.starts_with(&r_pfx) || a.name.starts_with(&rs_pfx)) && a.value == id {
                return true;
            }
        }
    }
    false
}

fn rewrite_content_types(
    part: &EditPart,
    images: &[ImageOutput],
    removed: &[(String, String)],
    keep: &[bool],
) -> Result<Vec<u8>> {
    let x = parse_source_xml(&part.data, "Types")?;
    let (Some(root), Some(tree)) = (x.root, x.tree.as_ref()) else {
        return Err(Error::format("Invalid [Content_Types].xml"));
    };
    let mut out = Vec::with_capacity(part.data.len() + 256);
    out.extend_from_slice(&x.bytes[..x.spans[root].start]);
    xml_start(&mut out, &x, Some(root), "Types");
    let mut seen = [0i8; 5]; // 0 unseen, 1 matching default, -1 conflicting default
    let mut at = x.spans[root].open;
    let mut ci = tree.nodes[root].first_child;
    while let Some(i) = ci {
        let n = &tree.nodes[i];
        if n.name.is_some() {
            let mut drop = false;
            if is_ns_local(n, CT_NS, "Default") {
                let ext = n.attribute("Extension");
                let ty = n.attribute("ContentType");
                for im in images {
                    if ext == Some(image_ext(im.format)) {
                        seen[im.format as usize] = if ty == Some(image_mime(im.format)) {
                            1
                        } else {
                            -1
                        };
                    }
                }
            }
            if is_ns_local(n, CT_NS, "Override")
                && let Some(pname) = n.attribute("PartName")
                && let Some(stripped) = pname.strip_prefix('/')
            {
                for (j, (_, target)) in removed.iter().enumerate() {
                    if !keep[j] && stripped == target {
                        drop = true;
                    }
                }
            }
            out.extend_from_slice(&x.bytes[at..x.spans[i].start]);
            if !drop {
                xml_raw(&mut out, &x, Some(i));
            }
            at = x.spans[i].end;
        }
        ci = n.next_sibling;
    }
    out.extend_from_slice(&x.bytes[at..x.spans[root].close]);
    for im in images {
        let idx = im.format as usize;
        let ext = image_ext(im.format);
        let mime = image_mime(im.format);
        if seen[idx] == 0 {
            out.extend_from_slice(
                format!("<Default xmlns=\"{CT_NS}\" Extension=\"{ext}\" ContentType=\"{mime}\"/>")
                    .as_bytes(),
            );
            seen[idx] = 1;
        } else if seen[idx] < 0 {
            out.extend_from_slice(format!("<Override xmlns=\"{CT_NS}\" PartName=\"/").as_bytes());
            escape_xml(&mut out, im.part.as_bytes());
            out.extend_from_slice(format!("\" ContentType=\"{mime}\"/>").as_bytes());
        }
    }
    xml_end(&mut out, &x, Some(root), "Types");
    out.extend_from_slice(&x.bytes[x.spans[root].end..]);
    Ok(out)
}

pub(crate) fn zip_add_part<W: std::io::Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    name: &str,
    data: &[u8],
) -> Result<()> {
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default());
    zip.start_file(name, opts)
        .map_err(|e| Error::limit(format!("ZIP start failed ({name}): {e}")))?;
    zip.write_all(data)
        .map_err(|e| Error::limit(format!("ZIP write failed ({name}): {e}")))
}

pub(crate) fn package_images<W: std::io::Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    parts: &[EditPart],
    main: &str,
    new_xml: &[u8],
    images: &[ImageOutput],
) -> Result<()> {
    if parts.is_empty() {
        return if images.is_empty() {
            Ok(())
        } else {
            Err(Error::argument("Images require base OPC parts"))
        };
    }
    let rp = rel_path_for(main).ok_or_else(|| Error::limit("Relationship path too long"))?;
    let relpart = part_named(parts, &rp);
    let orig_part = part_named(parts, main);
    let rels = match relpart {
        Some(p) => Some(parse_source_xml(&p.data, "Relationships")?),
        None => None,
    };
    let old = match orig_part {
        Some(p) => Some(parse_source_xml(&p.data, "document")?),
        None => None,
    };
    let now = parse_source_xml(new_xml, "document")?;

    let mut removed: Vec<(String, String)> = Vec::new();
    if let (Some(rxml), Some(rtree)) = (rels.as_ref(), rels.as_ref().and_then(|r| r.tree.as_ref()))
        && let Some(root) = rxml.root
    {
        let mut ci = rtree.nodes[root].first_child;
        while let Some(i) = ci {
            let n = &rtree.nodes[i];
            if is_ns_local(n, REL_NS, "Relationship")
                && let Some(id) = n.attribute("Id")
                && let Some(ty) = n.attribute("Type")
                && let Some(target) = n.attribute("Target")
                && (ty == format!("{R}/image") || ty == format!("{RS}/image"))
                && old.as_ref().is_some_and(|o| is_rid_referenced(o, id))
                && !is_rid_referenced(&now, id)
            {
                let resolved = if n.attribute("TargetMode") == Some("External") {
                    String::new()
                } else {
                    resolve_target(main, target)
                        .ok_or_else(|| Error::format("Invalid removed image target"))?
                };
                removed.push((id.to_owned(), resolved));
            }
            ci = n.next_sibling;
        }
    }

    let mut keep = vec![false; removed.len()];
    let mut relbuf = Vec::new();
    let mut typesbuf = Vec::new();

    if !images.is_empty() || !removed.is_empty() {
        if let (Some(rxml), Some(root), Some(rtree)) = (
            rels.as_ref(),
            rels.as_ref().and_then(|r| r.root),
            rels.as_ref().and_then(|r| r.tree.as_ref()),
        ) {
            relbuf.extend_from_slice(&rxml.bytes[..rxml.spans[root].start]);
            xml_start(&mut relbuf, rxml, Some(root), "Relationships");
            let mut at = rxml.spans[root].open;
            let mut ci = rtree.nodes[root].first_child;
            while let Some(i) = ci {
                let n = &rtree.nodes[i];
                if n.name.is_some() {
                    let drop = n
                        .attribute("Id")
                        .is_some_and(|id| removed.iter().any(|(rid, _)| rid == id));
                    relbuf.extend_from_slice(&rxml.bytes[at..rxml.spans[i].start]);
                    if !drop {
                        xml_raw(&mut relbuf, rxml, Some(i));
                    }
                    at = rxml.spans[i].end;
                }
                ci = n.next_sibling;
            }
            relbuf.extend_from_slice(&rxml.bytes[at..rxml.spans[root].close]);
        } else {
            relbuf.extend_from_slice(format!("<Relationships xmlns=\"{REL_NS}\">").as_bytes());
        }
        let strict = xml_r_ns(&now) == RS;
        for im in images {
            let r_base = if strict { RS } else { R };
            relbuf.extend_from_slice(
                format!(
                    "<Relationship xmlns=\"{REL_NS}\" Id=\"{}\" Type=\"{r_base}/image\" Target=\"",
                    im.rid
                )
                .as_bytes(),
            );
            escape_xml(&mut relbuf, im.target.as_bytes());
            relbuf.extend_from_slice(b"\"/>");
        }
        if let (Some(rxml), Some(root)) = (rels.as_ref(), rels.as_ref().and_then(|r| r.root)) {
            xml_end(&mut relbuf, rxml, Some(root), "Relationships");
            relbuf.extend_from_slice(&rxml.bytes[rxml.spans[root].end..]);
        } else {
            relbuf.extend_from_slice(b"</Relationships>");
        }

        // Check every remaining OPC .rels part for shared references to pruned targets.
        for p in parts {
            let Some(marker_pos) = p.name.find("_rels/") else {
                continue;
            };
            let Some(without_ext) = p.name.strip_suffix(".rels") else {
                continue;
            };
            let owner = if p.name == "_rels/.rels" {
                String::new()
            } else {
                format!(
                    "{}{}",
                    &p.name[..marker_pos],
                    &without_ext[marker_pos + 6..]
                )
            };
            let rx = if p.name == rp {
                parse_source_xml(&relbuf, "Relationships")?
            } else {
                parse_source_xml(&p.data, "Relationships")?
            };
            if let Some(rtree) = rx.tree.as_ref() {
                for n in &rtree.nodes {
                    if is_ns_local(n, REL_NS, "Relationship")
                        && n.attribute("TargetMode") != Some("External")
                        && let Some(target) = n.attribute("Target")
                        && let Some(resolved) = resolve_target(&owner, target)
                    {
                        for (k, (_, rt)) in removed.iter().enumerate() {
                            if !rt.is_empty() && resolved == *rt {
                                keep[k] = true;
                            }
                        }
                    }
                }
            }
        }
        let ct_part = part_named(parts, "[Content_Types].xml")
            .ok_or_else(|| Error::format("Missing [Content_Types].xml"))?;
        typesbuf = rewrite_content_types(ct_part, images, &removed, &keep)?;
    }

    for p in parts {
        if p.name == main {
            continue;
        }
        let drop = removed
            .iter()
            .enumerate()
            .any(|(j, (_, rt))| !keep[j] && !rt.is_empty() && p.name == *rt);
        if drop {
            continue;
        }
        if (!images.is_empty() || !removed.is_empty()) && p.name == rp {
            zip_add_part(zip, &rp, &relbuf)?;
        } else if (!images.is_empty() || !removed.is_empty()) && p.name == "[Content_Types].xml" {
            zip_add_part(zip, &p.name, &typesbuf)?;
        } else {
            zip_add_part(zip, &p.name, &p.data)?;
        }
    }
    if !images.is_empty() && relpart.is_none() {
        zip_add_part(zip, &rp, &relbuf)?;
    }
    for im in images {
        zip_add_part(zip, &im.part, &im.data)?;
    }
    Ok(())
}
