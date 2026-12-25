// SPDX-License-Identifier: MIT
//! Validate structural invariants before a permissive renderer can repair them.
use crate::edit::{EditDocument, PdfDict, PdfKind, PdfValue};
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use hayro_syntax::content::ops::TypedInstruction;
use hayro_syntax::object::Object;
use hayro_syntax::page::Page;
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct Summary {
    pub(crate) security: crate::PdfSecurityInfo,
    pub(crate) raw_info: Vec<(Vec<u8>, Vec<u8>)>,
}

pub(crate) fn info(doc: &mut EditDocument<'_>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut pairs = Vec::new();
    if let Ok(Some(dict)) = doc.info()
        && let Some(d) = dict.as_dict()
    {
        for key in [
            b"Title".as_slice(),
            b"Author",
            b"Subject",
            b"Keywords",
            b"Creator",
            b"Producer",
            b"CreationDate",
            b"ModDate",
        ] {
            if let Ok(Some(value)) = doc.dict_get(d, key)
                && let PdfKind::String(bytes) = value.kind
            {
                pairs.push((key.to_vec(), bytes));
            }
        }
    }
    pairs
}

pub(crate) fn structure(data: &[u8], control: Option<&Control<'_>>) -> Result<Summary> {
    let mut doc = EditDocument::open(data)?;
    doc.validate_root()?;
    if doc.is_encrypted() {
        let encryption = doc
            .trailer()
            .get(b"Encrypt")
            .cloned()
            .ok_or_else(|| Error::format("Missing PDF encryption dictionary"))?;
        let handler = doc.resolve(&encryption)?;
        match handler
            .as_dict()
            .and_then(|d| d.get(b"Filter"))
            .and_then(PdfValue::as_name)
        {
            Some(b"Standard") => {
                let d = handler
                    .as_dict()
                    .ok_or_else(|| Error::format("Invalid PDF encryption dictionary"))?;
                let revision = d
                    .get(b"R")
                    .and_then(PdfValue::as_int)
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| Error::format("Invalid PDF security revision"))?;
                if !(2..=6).contains(&revision) {
                    return Err(Error::unsupported("Unsupported PDF security revision"));
                }
                // Validate the standard record shape before handing credentials
                // to the library. Legacy writers may pad 48-byte records to
                // 127 bytes, but those extra bytes must be zero.
                if revision >= 5 {
                    for key in [b"O", b"U"] {
                        let record = d
                            .get(key)
                            .and_then(PdfValue::as_string_bytes)
                            .ok_or_else(|| Error::format("Missing PDF security record"))?;
                        if record.len() != 48
                            && !(record.len() == 127 && record[48..].iter().all(|&v| v == 0))
                        {
                            return Err(Error::format(
                                "Invalid PDF security record size or padding",
                            ));
                        }
                    }
                }
                let key_bits = d
                    .get(b"Length")
                    .and_then(PdfValue::as_int)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(if revision >= 5 { 256 } else { 40 });
                let permissions = d
                    .get(b"P")
                    .and_then(PdfValue::as_int)
                    .ok_or_else(|| Error::format("Missing PDF permissions"))?
                    as u32;
                let metadata_encrypted = d
                    .get(b"EncryptMetadata")
                    .and_then(PdfValue::as_bool)
                    .unwrap_or(true);
                return Ok(Summary {
                    security: crate::PdfSecurityInfo {
                        encrypted: true,
                        revision,
                        key_bits,
                        permissions,
                        metadata_encrypted,
                        owner_authenticated: false,
                    },
                    raw_info: Vec::new(),
                });
            }
            Some(_) => return Err(Error::unsupported("Unsupported PDF security handler")),
            None => return Err(Error::format("Invalid PDF security handler")),
        }
    }
    let catalog = doc
        .catalog()?
        .into_dict()
        .ok_or_else(|| Error::format("Invalid PDF catalog"))?;
    if catalog.get(b"Type").and_then(PdfValue::as_name) != Some(b"Catalog") {
        return Err(Error::format("PDF Root is not a catalog"));
    }
    let pages = catalog
        .get(b"Pages")
        .ok_or_else(|| Error::format("PDF Root lacks Pages"))?;
    let mut todo = vec![(pages.clone(), None, 0usize, false)];
    let mut seen = HashSet::new();
    let mut counts = vec![0usize; 129];
    while let Some((raw, parent, depth, has_media)) = todo.pop() {
        check_cancelled(control)?;
        if depth >= 128 || seen.len() >= Limits::MAX_NODES {
            return Err(Error::limit("PDF page tree exceeds limit"));
        }
        let id = EditDocument::reference_id(&raw)
            .ok_or_else(|| Error::format("Direct PDF page tree node"))?;
        if !seen.insert(id) {
            return Err(Error::format("Repeated or cyclic PDF page tree node"));
        }
        let node = doc
            .resolve(&raw)?
            .into_dict()
            .ok_or_else(|| Error::format("Invalid PDF page tree node"))?;
        if node.get(b"Parent").and_then(EditDocument::reference_id) != parent {
            return Err(Error::format("PDF page parent mismatch"));
        }
        let media = validate_attributes(&mut doc, &node)? || has_media;
        let n = match node.get(b"Type").and_then(PdfValue::as_name) {
            Some(b"Page") if depth != 0 && media => 1,
            Some(b"Pages") => {
                let children = doc
                    .dict_get(&node, b"Kids")?
                    .ok_or_else(|| Error::format("Missing PDF Kids"))?;
                let kids = children
                    .as_array()
                    .ok_or_else(|| Error::format("Invalid PDF Kids"))?;
                let count = doc
                    .dict_get(&node, b"Count")?
                    .and_then(|n| n.as_int())
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| Error::format("Invalid Pages count"))?;
                if count > Limits::MAX_PAGES
                    || kids.len() > Limits::MAX_PAGES
                    || todo.len() + kids.len() > Limits::MAX_NODES
                {
                    return Err(Error::limit("PDF page count exceeds limit"));
                }
                if kids.len() > count || (count > 0 && kids.is_empty()) {
                    return Err(Error::format("Incorrect PDF page count"));
                }
                counts[depth + 1] = count;
                todo.extend(
                    kids.iter()
                        .rev()
                        .map(|kid| (kid.clone(), Some(id), depth + 1, media)),
                );
                count
            }
            _ => {
                return Err(Error::format(
                    "Invalid PDF page tree type or missing MediaBox",
                ));
            }
        };
        if depth > 0 {
            counts[depth] = counts[depth]
                .checked_sub(n)
                .ok_or_else(|| Error::format("PDF page count mismatch"))?;
        }
        let next = todo.last().map_or(0, |(_, _, d, _)| *d);
        if next < depth && counts[next + 1..=depth].iter().any(|&n| n != 0) {
            return Err(Error::format("Incorrect PDF descendant count"));
        }
    }
    Ok(Summary {
        raw_info: info(&mut doc),
        ..Summary::default()
    })
}
fn validate_attributes(doc: &mut EditDocument<'_>, node: &PdfDict) -> Result<bool> {
    let mut media = false;
    for key in [b"MediaBox".as_slice(), b"CropBox"] {
        if let Some(value) = doc.dict_get(node, key)? {
            let coords = value
                .as_array()
                .filter(|a| a.len() == 4)
                .ok_or_else(|| Error::format("PDF box must have four coordinates"))?;
            let mut values = [0.; 4];
            for (dst, v) in values.iter_mut().zip(coords) {
                *dst = doc
                    .resolve(v)?
                    .as_number()
                    .filter(|n| n.abs() <= Limits::MAX_COORD)
                    .ok_or_else(|| Error::format("Invalid PDF box coordinate"))?;
            }
            if (values[0] - values[2]).abs() < f64::EPSILON
                || (values[1] - values[3]).abs() < f64::EPSILON
            {
                return Err(Error::format("Degenerate PDF box"));
            }
            media |= key == b"MediaBox";
        }
    }
    if let Some(v) = doc.dict_get(node, b"Rotate")?
        && v.as_int().is_none_or(|n| n % 90 != 0)
    {
        return Err(Error::format(
            "PDF Rotate must be an integer multiple of 90",
        ));
    }
    if let Some(v) = doc.dict_get(node, b"UserUnit")?
        && v.as_number().is_none_or(|n| n <= 0. || n > 75000.)
    {
        return Err(Error::format("Invalid PDF UserUnit"));
    }
    if let Some(v) = doc.dict_get(node, b"Resources")?
        && !matches!(v.kind, PdfKind::Dict(_))
    {
        return Err(Error::format("Invalid PDF page Resources"));
    }
    Ok(media)
}

/// Page-local charges. Parsing and checking streams is done once even if a
/// viewer redraws many tiles. A failed or cancelled check never fills a slot.
#[derive(Default, Clone, Copy)]
pub(crate) struct ContentWork {
    pub(crate) operators: usize,
    pub(crate) image_pixels: usize,
    pub(crate) soft_mask: bool,
    pub(crate) group: bool,
}

impl ContentWork {
    fn image(&mut self, stream: &hayro_syntax::object::Stream<'_>) {
        let dict = stream.dict();
        self.soft_mask |= dict.contains_key(b"SMask") || dict.contains_key(b"Mask");
        self.group |= dict.contains_key(b"Group");
        let dimension = |key: &[u8], short: &[u8]| {
            dict.get::<u32>(key)
                .or_else(|| dict.get::<u32>(short))
                .unwrap_or_default() as usize
        };
        self.image_pixels = self
            .image_pixels
            .saturating_add(dimension(b"Width", b"W").saturating_mul(dimension(b"Height", b"H")));
    }
}

pub(crate) fn checked_work(
    page: &Page<'_>,
    slot: Option<&std::sync::OnceLock<ContentWork>>,
    control: Option<&Control<'_>>,
) -> Result<ContentWork> {
    check_cancelled(control)?;
    if let Some(work) = slot.and_then(std::sync::OnceLock::get) {
        return Ok(*work);
    }
    let work = contents(page, control)?;
    if let Some(cell) = slot {
        let _ = cell.set(work);
    }
    Ok(work)
}

/// Validate every member separately. The renderer skips broken array members.
fn contents(page: &Page<'_>, control: Option<&Control<'_>>) -> Result<ContentWork> {
    let mut work = ContentWork {
        group: page.raw().contains_key(b"Group"),
        ..Default::default()
    };
    check_cancelled(control)?;
    if !page.raw().contains_key(b"Contents") {
        return Ok(work);
    }
    let invalid = || Error::format("Invalid PDF page content stream");
    match page.raw().get::<Object<'_>>(b"Contents") {
        Some(Object::Null(_)) => return Ok(work),
        Some(Object::Stream(stream)) => validate_stream(&stream, control)?,
        Some(Object::Array(array)) => {
            let mut total = 0;
            for value in array.iter::<Object<'_>>() {
                check_cancelled(control)?;
                let Object::Stream(s) = value else {
                    return Err(invalid());
                };
                validate_stream(&s, control)?;
                total += s.decoded_data().map_err(|_| invalid())?.len() + 1;
                if total as u64 > Limits::MAX_INPUT {
                    return Err(Error::limit("PDF page content exceeds limit"));
                }
            }
        }
        _ => return Err(invalid()),
    }
    let bytes = page.page_stream().ok_or_else(invalid)?;
    if bytes.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("PDF page content exceeds limit"));
    }
    let mut iter = page.typed_operations();
    let mut compat = 0usize;
    let mut steps = 0usize;
    while let Some(op) = iter.next() {
        steps += 1;
        if steps.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        if steps > Limits::MAX_ITEMS {
            return Err(Error::limit("PDF page operator limit"));
        }
        match op {
            TypedInstruction::TextFont(f) => {
                if let Some(font) = page.resources().get_font(f.0)
                    && let Some(desc) =
                        font.get::<hayro_syntax::object::Dict<'_>>(b"FontDescriptor")
                    && let Some([x0, y0, x1, y1]) = desc.get::<[f64; 4]>(b"FontBBox")
                    && (x1 < x0 || y1 < y0)
                {
                    return Err(Error::format("Inverted PDF font bounding box"));
                }
            }
            TypedInstruction::SetGraphicsState(gs) => {
                if let Some(dict) = page.resources().get_ext_g_state(gs.0) {
                    work.soft_mask |= dict
                        .get::<hayro_syntax::object::Dict<'_>>(b"SMask")
                        .is_some();
                }
            }
            TypedInstruction::XObject(x) => {
                if let Some(stream) = page.resources().get_x_object(x.0) {
                    work.image(&stream);
                }
            }
            TypedInstruction::InlineImage(image) => work.image(image.0),
            TypedInstruction::BeginCompatibility(_) => compat += 1,
            TypedInstruction::EndCompatibility(_) => compat = compat.saturating_sub(1),
            // Even an invalid marked-content tag opens a scope. The text
            // interpreter handles the matching EMC without exporting a tag.
            TypedInstruction::Fallback(op) if matches!(&**op, b"BDC" | b"BMC") => {}
            TypedInstruction::Fallback(_) if compat == 0 => {
                return Err(Error::format("Invalid PDF content operator"));
            }
            _ => {}
        }
    }
    check_cancelled(control)?;
    work.operators = steps;
    Ok(work)
}

// The display backend can recover a prefix of a corrupt compressed stream.
// Require a complete zlib stream for content before accepting a partial page.
fn validate_stream(
    stream: &hayro_syntax::object::Stream<'_>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    use flate2::{Decompress, FlushDecompress, Status};
    if stream.filters().first() != Some(&hayro_syntax::Filter::FlateDecode) {
        return Ok(());
    }
    let data = stream.raw_data();
    let mut decoder = Decompress::new(true);
    let mut buffer = [0; 16384];
    loop {
        check_cancelled(control)?;
        let prev = (decoder.total_in(), decoder.total_out());
        let status = decoder
            .decompress(&data[prev.0 as usize..], &mut buffer, FlushDecompress::None)
            .map_err(|_| Error::format("Invalid compressed PDF content"))?;
        if decoder.total_out() > Limits::MAX_INPUT {
            return Err(Error::limit("PDF page expansion limit"));
        }
        if status == Status::StreamEnd {
            return Ok(());
        }
        if prev == (decoder.total_in(), decoder.total_out()) {
            return Err(Error::format("Truncated compressed PDF content"));
        }
    }
}
