// SPDX-License-Identifier: MIT

//! Incremental PDF annotation writing and removal (`include/exr/pdf_edit.h`).

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::fixed::PageAnnotation;

use crate::edit::{
    EditDocument, PdfDict, PdfValue, RevisionWriter, format_pdf_real, write_dict, write_value,
};

/// Options for [`annotation_write`], matching `exr_pdf_annotation_write_options`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfAnnotationWriteOptions {
    /// Annotation RGB color as `0xRRGGBB`.
    pub color: u32,
    /// Appearance opacity in `[0, 1]`.
    pub opacity: f64,
}

impl Default for PdfAnnotationWriteOptions {
    fn default() -> Self {
        Self {
            color: 0x00ff_ff00,
            opacity: 0.35,
        }
    }
}

const PROPERTY_KEYS: [(&str, &[u8]); 5] = [
    ("http://purl.org/dc/terms/description", b"Contents"),
    ("http://purl.org/dc/terms/creator", b"T"),
    ("http://purl.org/dc/terms/subject", b"Subj"),
    ("http://ns.adobe.com/xap/1.0/CreateDate", b"CreationDate"),
    ("http://ns.adobe.com/xap/1.0/ModifyDate", b"M"),
];

const ANNOTATION_SKIP: [&[u8]; 15] = [
    b"Type",
    b"Subtype",
    b"NM",
    b"Rect",
    b"QuadPoints",
    b"P",
    b"Contents",
    b"T",
    b"Subj",
    b"CreationDate",
    b"M",
    b"AP",
    b"C",
    b"CA",
    b"AS",
];

/// Validate and upsert a Text or text-markup annotation on a zero-based page.
///
/// The original input is never modified. A successful edit appends an
/// incremental revision whose leading bytes are byte-for-byte identical to
/// `data`. Returns an independent `Vec<u8>`.
pub fn annotation_write(
    data: &[u8],
    page_index: usize,
    annotation: &PageAnnotation,
    options: Option<&PdfAnnotationWriteOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    check_cancelled(control)?;
    let config = options.copied().unwrap_or_default();
    if config.color > 0x00ff_ffff
        || !config.opacity.is_finite()
        || !(0.0..=1.0).contains(&config.opacity)
    {
        return Err(Error::argument("Invalid PDF annotation color or opacity"));
    }
    validate_annotation(annotation, control)?;

    let mut doc = EditDocument::open_unencrypted(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let pages = doc.pages()?;
    let page = pages
        .get(page_index)
        .cloned()
        .ok_or_else(|| Error::argument("PDF annotation page is out of range"))?;
    let slots = collect_slots(&mut doc, &page, Some(&annotation.id), control)?;
    let match_index = slots.match_index;
    require_no_permission_constraints(&mut doc)?;
    if doc.header_version() < (1, 4) {
        return Err(Error::format(
            "PDF annotation appearance writing requires PDF 1.4 or newer",
        ));
    }

    let page_id = page.id;
    let page_generation = page.generation;
    let mut writer = RevisionWriter::new(&doc);
    let (_appearance_id, annotation_id, annotation_generation, annotation_value) =
        if let Some(index) = match_index {
            let slot = &slots.items[index];
            let existing = if slot.resolved.is_null() {
                PdfDict::new()
            } else {
                slot.resolved
                    .as_dict()
                    .ok_or_else(|| Error::format("PDF annotation is not a dictionary"))?
                    .clone()
            };
            let previous_had_f = existing.contains(b"F");
            let (annotation_id, annotation_generation) =
                if let Some((id, generation)) = EditDocument::reference_id(&slot.raw) {
                    let _ = id;
                    (id, generation)
                } else {
                    (writer.reserve_id()?, 0)
                };
            if annotation_id == page_id {
                return Err(Error::format("PDF page and annotation share an object"));
            }
            let appearance_id = writer.reserve_id()?;
            build_appearance_stream(
                &mut writer,
                appearance_id,
                annotation,
                config.color,
                config.opacity,
                control,
            )?;
            let mut dict = existing;
            rewrite_annotation_dict(
                &mut dict,
                annotation,
                page_id,
                page_generation,
                appearance_id,
                config,
                previous_had_f,
            );
            let annotation_value = PdfValue::dict(dict);
            (
                appearance_id,
                annotation_id,
                annotation_generation,
                annotation_value,
            )
        } else {
            if slots.items.len() >= Limits::MAX_ANNOTATIONS {
                return Err(Error::limit("PDF page exceeds 4096 annotations"));
            }
            let appearance_id = writer.reserve_id()?;
            let annotation_id = writer.reserve_id()?;
            build_appearance_stream(
                &mut writer,
                appearance_id,
                annotation,
                config.color,
                config.opacity,
                control,
            )?;
            let mut dict = PdfDict::new();
            rewrite_annotation_dict(
                &mut dict,
                annotation,
                page_id,
                page_generation,
                appearance_id,
                config,
                false,
            );
            (appearance_id, annotation_id, 0, PdfValue::dict(dict))
        };
    let annotation_ref = PdfValue::reference(annotation_id, annotation_generation);
    writer.append_value(annotation_id, annotation_generation, &annotation_value)?;
    write_page_with_annotations(
        &mut writer,
        &doc,
        &page,
        &slots.items,
        match_index.or(Some(slots.items.len())),
        Some(&annotation_ref),
        None,
    )?;
    writer.finish(&doc, None, None, control)
}

/// Remove an annotation by nonempty `/NM` identifier and any associated Popup.
///
/// A missing identifier returns an independent byte-for-byte copy of `data`.
pub fn annotation_remove(
    data: &[u8],
    page_index: usize,
    id: &str,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    check_cancelled(control)?;
    validate_pdf_text(id, true, false)?;
    let mut doc = EditDocument::open_unencrypted(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let pages = doc.pages()?;
    let page = pages
        .get(page_index)
        .cloned()
        .ok_or_else(|| Error::argument("PDF annotation page is out of range"))?;
    let mut slots = collect_slots(&mut doc, &page, Some(id), control)?;
    let Some(match_index) = slots.match_index else {
        poll_control(control, Stage::Export, data.len() as u64, data.len() as u64)?;
        return Ok(data.to_vec());
    };
    require_no_permission_constraints(&mut doc)?;

    let matched = &slots.items[match_index];
    let matched_id = EditDocument::reference_id(&matched.raw).map(|(id, _)| id);
    let popup_id = matched
        .resolved
        .as_dict()
        .and_then(|dict| dict.get(b"Popup"))
        .and_then(EditDocument::reference_id)
        .map(|(id, _)| id);
    slots.remove_flags[match_index] = true;
    for index in 0..slots.items.len() {
        if slots.remove_flags[index] {
            continue;
        }
        let item = &slots.items[index];
        let Some(dict) = item.resolved.as_dict() else {
            continue;
        };
        let subtype = dict.get(b"Subtype").and_then(PdfValue::as_name);
        let is_popup = subtype == Some(b"Popup".as_slice());
        if is_popup
            && (popup_id.is_some()
                && EditDocument::reference_id(&item.raw).map(|(id, _)| id) == popup_id)
        {
            slots.remove_flags[index] = true;
            continue;
        }
        if is_popup
            && matched_id.is_some()
            && dict
                .get(b"Parent")
                .and_then(EditDocument::reference_id)
                .map(|(id, _)| id)
                == matched_id
        {
            slots.remove_flags[index] = true;
        }
    }

    let mut writer = RevisionWriter::new(&doc);
    write_page_with_annotations(
        &mut writer,
        &doc,
        &page,
        &slots.items,
        None,
        None,
        Some(&slots.remove_flags),
    )?;
    writer.finish(&doc, None, None, control)
}

fn validate_pdf_text(text: &str, nonempty: bool, encode_utf16: bool) -> Result<()> {
    if nonempty && text.is_empty() {
        return Err(Error::argument("Missing PDF annotation text"));
    }
    if text.len() > 65_536 {
        return Err(Error::limit("PDF annotation text exceeds 64 KiB"));
    }
    if encode_utf16 {
        let mut encoded = 2usize;
        for ch in text.chars() {
            encoded += if u32::from(ch) > 0xffff { 4 } else { 2 };
        }
        if encoded > 65_536 {
            return Err(Error::limit("PDF annotation UTF-16 string exceeds 64 KiB"));
        }
    }
    Ok(())
}

fn validate_annotation(annotation: &PageAnnotation, control: Option<&Control<'_>>) -> Result<()> {
    let kind = annotation.kind.as_str();
    if !matches!(
        kind,
        "Text" | "Highlight" | "Underline" | "StrikeOut" | "Squiggly"
    ) {
        return Err(Error::argument("Unsupported PDF annotation subtype"));
    }
    validate_pdf_text(&annotation.id, true, true)?;
    let b = annotation.bounds;
    if b.iter()
        .any(|v| !v.is_finite() || v.abs() > Limits::MAX_COORD)
    {
        return Err(Error::argument("Invalid PDF annotation bounds"));
    }
    if b[0] >= b[2] || b[1] >= b[3] {
        return Err(Error::argument(
            "PDF annotation bounds require positive area",
        ));
    }
    if b[2] - b[0] > Limits::MAX_COORD || b[3] - b[1] > Limits::MAX_COORD {
        return Err(Error::argument(
            "PDF annotation dimensions exceed appearance bounds",
        ));
    }
    if annotation.quads.len() > 32_768 {
        return Err(Error::limit("PDF annotation exceeds 32768 quads"));
    }
    if kind == "Text" {
        if !annotation.quads.is_empty() {
            return Err(Error::argument("Invalid quads for PDF annotation subtype"));
        }
    } else if annotation.quads.is_empty() {
        return Err(Error::argument("Invalid quads for PDF annotation subtype"));
    }
    for (index, quad) in annotation.quads.iter().enumerate() {
        if index % 256 == 0 {
            check_cancelled(control)?;
        }
        for (corner, value) in quad.iter().enumerate() {
            let axis = corner % 2;
            if !value.is_finite() || *value < b[axis] || *value > b[axis + 2] {
                return Err(Error::argument("PDF annotation quad is outside its bounds"));
            }
        }
        let hull = quad_hull(quad)
            .ok_or_else(|| Error::argument("PDF annotation quad must have four convex corners"))?;
        if matches!(kind, "Underline" | "StrikeOut" | "Squiggly")
            && quad_edges(quad, &hull).is_none()
        {
            return Err(Error::argument(
                "PDF line markup requires its first two corners to declare the text top edge",
            ));
        }
    }
    if annotation.properties.len() > 5 {
        return Err(Error::argument("Unsupported PDF annotation properties"));
    }
    let mut seen = 0u8;
    for entry in &annotation.properties {
        let Some(index) = PROPERTY_KEYS
            .iter()
            .position(|(key, _)| *key == entry.key.as_str())
        else {
            return Err(Error::argument(
                "Unsupported or duplicate PDF annotation property",
            ));
        };
        if seen & (1 << index) != 0 {
            return Err(Error::argument(
                "Unsupported or duplicate PDF annotation property",
            ));
        }
        seen |= 1 << index;
        validate_pdf_text(&entry.value, false, true)?;
    }
    Ok(())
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

struct Slots {
    items: Vec<Slot>,
    match_index: Option<usize>,
    remove_flags: Vec<bool>,
}

struct Slot {
    raw: PdfValue,
    resolved: PdfValue,
}

fn collect_slots(
    doc: &mut EditDocument<'_>,
    page: &crate::edit::PageRef,
    wanted: Option<&str>,
    control: Option<&Control<'_>>,
) -> Result<Slots> {
    let raw_annots = page.dict.get(b"Annots").cloned();
    let Some(raw_annots) = raw_annots else {
        return Ok(Slots {
            items: Vec::new(),
            match_index: None,
            remove_flags: Vec::new(),
        });
    };
    let resolved_annots = doc.resolve(&raw_annots)?;
    if resolved_annots.is_null() {
        return Ok(Slots {
            items: Vec::new(),
            match_index: None,
            remove_flags: Vec::new(),
        });
    }
    let raw_items = resolved_annots
        .as_array()
        .ok_or_else(|| Error::format("PDF Annots is not an array"))?
        .to_vec();
    if raw_items.len() > Limits::MAX_ANNOTATIONS {
        return Err(Error::limit("PDF page exceeds 4096 annotations"));
    }
    let mut items = Vec::with_capacity(raw_items.len());
    let mut match_index = None;
    let total = raw_items.len() as u64;
    for (index, raw) in raw_items.into_iter().enumerate() {
        poll_control(control, Stage::Read, index as u64, total)?;
        let resolved = doc.resolve(&raw)?;
        if !resolved.is_null() {
            let dict = resolved
                .as_dict()
                .ok_or_else(|| Error::format("PDF annotation is not a dictionary"))?;
            if let Some(wanted) = wanted
                && let Some(nm) = dict.get(b"NM")
                && !nm.is_null()
            {
                let name = nm.decode_text_string()?;
                if name == wanted {
                    if match_index.is_some() {
                        return Err(Error::format("Ambiguous PDF annotation ID"));
                    }
                    match_index = Some(index);
                }
            }
        }
        items.push(Slot { raw, resolved });
    }
    let count = items.len();
    Ok(Slots {
        remove_flags: vec![false; count],
        items,
        match_index,
    })
}

fn rewrite_annotation_dict(
    dict: &mut PdfDict,
    annotation: &PageAnnotation,
    page_id: u32,
    page_generation: u16,
    appearance_id: u32,
    config: PdfAnnotationWriteOptions,
    previous_had_f: bool,
) {
    for key in ANNOTATION_SKIP {
        dict.remove(key);
    }
    // Preserve insertion order of the existing unknown entries; supported keys
    // are appended below in a stable order.
    dict.insert(b"Type".to_vec(), PdfValue::name(b"Annot".to_vec()));
    dict.insert(
        b"Subtype".to_vec(),
        PdfValue::name(annotation.kind.as_bytes().to_vec()),
    );
    dict.insert(b"P".to_vec(), PdfValue::reference(page_id, page_generation));
    dict.insert(
        b"NM".to_vec(),
        PdfValue::string(crate::edit::encode_pdf_text_string(&annotation.id)),
    );
    dict.insert(
        b"Rect".to_vec(),
        PdfValue::array(
            annotation
                .bounds
                .iter()
                .map(|v| PdfValue::real(*v))
                .collect(),
        ),
    );
    if !previous_had_f {
        dict.insert(b"F".to_vec(), PdfValue::int(4));
    }
    if !annotation.quads.is_empty() {
        let mut flat = Vec::with_capacity(annotation.quads.len() * 8);
        for quad in &annotation.quads {
            for value in quad {
                flat.push(PdfValue::real(*value));
            }
        }
        dict.insert(b"QuadPoints".to_vec(), PdfValue::array(flat));
    }
    for entry in &annotation.properties {
        if let Some((_, pdf_key)) = PROPERTY_KEYS
            .iter()
            .find(|(key, _)| *key == entry.key.as_str())
        {
            dict.insert(
                pdf_key.to_vec(),
                PdfValue::string(crate::edit::encode_pdf_text_string(&entry.value)),
            );
        }
    }
    let rgb = [
        f64::from((config.color >> 16) & 0xff) / 255.0,
        f64::from((config.color >> 8) & 0xff) / 255.0,
        f64::from(config.color & 0xff) / 255.0,
    ];
    dict.insert(
        b"C".to_vec(),
        PdfValue::array(rgb.iter().map(|v| PdfValue::real(*v)).collect()),
    );
    dict.insert(b"CA".to_vec(), PdfValue::real(config.opacity));
    let mut ap = PdfDict::new();
    ap.insert(b"N".to_vec(), PdfValue::reference(appearance_id, 0));
    dict.insert(b"AP".to_vec(), PdfValue::dict(ap));
}

fn build_appearance_stream(
    writer: &mut RevisionWriter<'_>,
    appearance_id: u32,
    annotation: &PageAnnotation,
    color: u32,
    opacity: f64,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let width = annotation.bounds[2] - annotation.bounds[0];
    let height = annotation.bounds[3] - annotation.bounds[1];
    let rgb = [
        f64::from((color >> 16) & 0xff) / 255.0,
        f64::from((color >> 8) & 0xff) / 255.0,
        f64::from(color & 0xff) / 255.0,
    ];
    let mut content = Vec::new();
    content.extend_from_slice(b"q /GS gs ");
    for value in rgb {
        content.extend_from_slice(format_pdf_real(value).as_bytes());
        content.push(b' ');
    }
    content.extend_from_slice(b"rg\n");
    match annotation.kind.as_str() {
        "Highlight" => {
            let mut seen = std::collections::HashSet::new();
            for (index, quad) in annotation.quads.iter().enumerate() {
                if index % 256 == 0 {
                    check_cancelled(control)?;
                }
                let hull =
                    quad_hull(quad).ok_or_else(|| Error::argument("Invalid PDF highlight quad"))?;
                if !seen.insert(hull.map(|p| p.map(f64::to_bits))) {
                    continue;
                }
                for (corner, point) in hull.iter().enumerate() {
                    content.extend_from_slice(
                        format_pdf_real(point[0] - annotation.bounds[0]).as_bytes(),
                    );
                    content.push(b' ');
                    content.extend_from_slice(
                        format_pdf_real(point[1] - annotation.bounds[1]).as_bytes(),
                    );
                    content.extend_from_slice(if corner == 0 { b" m " } else { b" l " });
                }
                content.extend_from_slice(b"h\n");
            }
            content.extend_from_slice(b"f\n");
        }
        "Underline" | "StrikeOut" | "Squiggly" => {
            write_line_appearance(
                &mut content,
                &annotation.kind,
                &annotation.quads,
                annotation.bounds,
                control,
            )?;
        }
        _ => {
            let border = width.min(height) / 32.0;
            content.extend_from_slice(b"0.2 0.2 0.2 RG ");
            content.extend_from_slice(format_pdf_real(border).as_bytes());
            content.extend_from_slice(b" w 0 0 ");
            content.extend_from_slice(format_pdf_real(width).as_bytes());
            content.push(b' ');
            content.extend_from_slice(format_pdf_real(height).as_bytes());
            content.extend_from_slice(b" re B\n");
            content.extend_from_slice(format_pdf_real(width * 0.65).as_bytes());
            content.push(b' ');
            content.extend_from_slice(format_pdf_real(height).as_bytes());
            content.extend_from_slice(b" m ");
            content.extend_from_slice(format_pdf_real(width * 0.65).as_bytes());
            content.push(b' ');
            content.extend_from_slice(format_pdf_real(height * 0.65).as_bytes());
            content.extend_from_slice(b" l ");
            content.extend_from_slice(format_pdf_real(width).as_bytes());
            content.push(b' ');
            content.extend_from_slice(format_pdf_real(height * 0.65).as_bytes());
            content.extend_from_slice(b" l S\n");
        }
    }
    content.extend_from_slice(b"Q\n");
    if content.len() > 64 * 1024 * 1024 {
        return Err(Error::limit("PDF annotation appearance exceeds 64 MiB"));
    }
    let mut body = Vec::new();
    body.extend_from_slice(b"<< /Type /XObject /Subtype /Form /FormType 1 /BBox [0 0 ");
    body.extend_from_slice(format_pdf_real(width).as_bytes());
    body.push(b' ');
    body.extend_from_slice(format_pdf_real(height).as_bytes());
    body.extend_from_slice(b"] /Resources << /ExtGState << /GS << /Type /ExtGState /ca ");
    body.extend_from_slice(format_pdf_real(opacity).as_bytes());
    body.extend_from_slice(b" /CA ");
    body.extend_from_slice(format_pdf_real(opacity).as_bytes());
    body.extend_from_slice(b" >> >> >> /Length ");
    body.extend_from_slice(content.len().to_string().as_bytes());
    body.extend_from_slice(b" >>\nstream\n");
    body.extend_from_slice(&content);
    body.extend_from_slice(b"endstream");
    writer.append_object(appearance_id, 0, &body)
}

pub(crate) fn write_line_appearance(
    content: &mut Vec<u8>,
    kind: &str,
    quads: &[[f64; 8]],
    bounds: [f64; 4],
    control: Option<&Control<'_>>,
) -> Result<()> {
    let squiggly = kind == "Squiggly";
    let strike = kind == "StrikeOut";
    let top = if strike { 0.46 } else { 0.90 };
    let bottom = if strike { 0.54 } else { 0.98 };
    let mut seen = std::collections::HashSet::new();
    let mut segments = 0usize;
    for (index, quad) in quads.iter().enumerate() {
        if index % 256 == 0 {
            check_cancelled(control)?;
        }
        let hull =
            quad_hull(quad).ok_or_else(|| Error::argument("Invalid PDF line markup quad"))?;
        let edges = quad_edges(quad, &hull)
            .ok_or_else(|| Error::argument("Invalid PDF line markup quad"))?;
        if !seen.insert(hull.map(|p| p.map(f64::to_bits))) {
            continue;
        }
        let forward = cross(edges[0], edges[1], edges[3]) > 0.0;
        let mut steps = 1usize;
        if squiggly {
            let length = f64::midpoint(distance(edges[0], edges[1]), distance(edges[2], edges[3]));
            let height = f64::midpoint(distance(edges[0], edges[2]), distance(edges[1], edges[3]));
            let required = (4.0 * length / height).ceil();
            if !required.is_finite() || required > 16_384.0 {
                return Err(Error::limit(
                    "PDF squiggly exceeds 16384 appearance intervals",
                ));
            }
            steps = required as usize;
            if steps < 2 {
                steps = 2;
            }
            if steps % 2 == 1 {
                steps += 1;
            }
        }
        let added = 2 * (steps + 1) + 1;
        if added > 1_048_576usize.saturating_sub(segments) {
            return Err(Error::limit(
                "PDF annotation appearance exceeds one million path segments",
            ));
        }
        segments += added;
        for j in 0..=steps {
            if j % 256 == 0 {
                check_cancelled(control)?;
            }
            let at = if forward { j } else { steps - j };
            let down = if squiggly {
                0.90 + if at % 2 == 1 { 0.05 } else { -0.05 } - 0.025
            } else {
                top
            };
            let point = quad_position(&edges, at as f64 / steps as f64, down);
            write_path_point(content, point, bounds, j == 0);
        }
        for j in 0..=steps {
            if j % 256 == 0 {
                check_cancelled(control)?;
            }
            let at = if forward { steps - j } else { j };
            let down = if squiggly {
                0.90 + if at % 2 == 1 { 0.05 } else { -0.05 } + 0.025
            } else {
                bottom
            };
            let point = quad_position(&edges, at as f64 / steps as f64, down);
            write_path_point(content, point, bounds, false);
        }
        content.extend_from_slice(b"h\n");
    }
    content.extend_from_slice(b"f\n");
    Ok(())
}

fn write_path_point(out: &mut Vec<u8>, point: [f64; 2], bounds: [f64; 4], first: bool) {
    out.extend_from_slice(format_pdf_real(point[0] - bounds[0]).as_bytes());
    out.push(b' ');
    out.extend_from_slice(format_pdf_real(point[1] - bounds[1]).as_bytes());
    out.extend_from_slice(if first { b" m " } else { b" l " });
}

fn quad_position(edges: &[[f64; 2]; 4], along: f64, down: f64) -> [f64; 2] {
    let top = [
        edges[0][0] + (edges[1][0] - edges[0][0]) * along,
        edges[0][1] + (edges[1][1] - edges[0][1]) * along,
    ];
    let bottom = [
        edges[2][0] + (edges[3][0] - edges[2][0]) * along,
        edges[2][1] + (edges[3][1] - edges[2][1]) * along,
    ];
    [
        top[0] + (bottom[0] - top[0]) * down,
        top[1] + (bottom[1] - top[1]) * down,
    ]
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn cross(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn quad_points(quad: &[f64; 8]) -> [[f64; 2]; 4] {
    [
        [quad[0], quad[1]],
        [quad[2], quad[3]],
        [quad[4], quad[5]],
        [quad[6], quad[7]],
    ]
}

/// Monotone-chain convex hull matching `quad_hull` in `src/pdf_write.c`.
pub(crate) fn quad_hull(quad: &[f64; 8]) -> Option<[[f64; 2]; 4]> {
    let points = quad_points(quad);
    let mut sorted = points;
    for i in 0..4 {
        let mut j = i;
        while j > 0
            && (sorted[j - 1][0] > sorted[j][0]
                || (sorted[j - 1][0].to_bits() == sorted[j][0].to_bits()
                    && sorted[j - 1][1] > sorted[j][1]))
        {
            sorted.swap(j - 1, j);
            j -= 1;
        }
    }
    let mut hull = [[0.0f64; 2]; 8];
    let mut n = 0usize;
    for point in sorted {
        while n >= 2 && cross(hull[n - 2], hull[n - 1], point) <= 0.0 {
            n -= 1;
        }
        hull[n] = point;
        n += 1;
    }
    let lower = n;
    for i in (1..4).rev() {
        let point = sorted[i - 1];
        while n > lower && cross(hull[n - 2], hull[n - 1], point) <= 0.0 {
            n -= 1;
        }
        hull[n] = point;
        n += 1;
    }
    if n != 5 {
        return None;
    }
    Some([hull[0], hull[1], hull[2], hull[3]])
}

/// Match `quad_edges` in `src/pdf_write.c`.
pub(crate) fn quad_edges(quad: &[f64; 8], hull: &[[f64; 2]; 4]) -> Option<[[f64; 2]; 4]> {
    let mut first = None;
    let mut second = None;
    for (index, point) in hull.iter().enumerate() {
        if point[0].to_bits() == quad[0].to_bits() && point[1].to_bits() == quad[1].to_bits() {
            first = Some(index);
        }
        if point[0].to_bits() == quad[2].to_bits() && point[1].to_bits() == quad[3].to_bits() {
            second = Some(index);
        }
    }
    let (first, second) = (first?, second?);
    let mut edges = [[0.0; 2]; 4];
    edges[0] = hull[first];
    edges[1] = hull[second];
    if (first + 1) % 4 == second {
        edges[2] = hull[(first + 3) % 4];
        edges[3] = hull[(first + 2) % 4];
    } else if (first + 3) % 4 == second {
        edges[2] = hull[(first + 1) % 4];
        edges[3] = hull[(first + 2) % 4];
    } else {
        return None;
    }
    Some(edges)
}

fn write_page_with_annotations(
    writer: &mut RevisionWriter<'_>,
    doc: &EditDocument<'_>,
    page: &crate::edit::PageRef,
    slots: &[Slot],
    replace_index: Option<usize>,
    replacement: Option<&PdfValue>,
    remove_flags: Option<&[bool]>,
) -> Result<()> {
    let mut dict = page.dict.clone();
    let mut annots = Vec::new();
    for (index, slot) in slots.iter().enumerate() {
        if remove_flags.is_some_and(|flags| flags[index]) {
            continue;
        }
        if replace_index == Some(index) {
            if let Some(value) = replacement {
                annots.push(value.clone());
            }
            continue;
        }
        annots.push(slot.raw.clone());
    }
    if let Some(index) = replace_index
        && index >= slots.len()
        && let Some(value) = replacement
    {
        annots.push(value.clone());
    }
    dict.remove(b"Annots");
    let mut body = Vec::new();
    write_dict(&mut body, &dict, doc.input(), &[b"Annots"]);
    body.truncate(body.len().saturating_sub(2));
    body.extend_from_slice(b" /Annots [");
    for (index, item) in annots.iter().enumerate() {
        if index > 0 {
            body.push(b' ');
        }
        write_value(&mut body, item, doc.input());
    }
    body.extend_from_slice(b"] >>");
    writer.append_object(page.id, page.generation, &body)
}
