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
    structure_from(EditDocument::open(data)?, control)
}

pub(crate) fn structure_from(
    mut doc: EditDocument<'_>,
    control: Option<&Control<'_>>,
) -> Result<Summary> {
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
    let mut todo = vec![(EditDocument::reference_id(pages), None, 0usize, false)];
    let mut seen = HashSet::new();
    let mut counts = vec![0usize; 129];
    while let Some((raw, parent, depth, has_media)) = todo.pop() {
        check_cancelled(control)?;
        if depth >= 128 || seen.len() >= Limits::MAX_NODES {
            return Err(Error::limit("PDF page tree exceeds limit"));
        }
        let id = raw.ok_or_else(|| Error::format("Direct PDF page tree node"))?;
        if !seen.insert(id) {
            return Err(Error::format("Repeated or cyclic PDF page tree node"));
        }
        let node = doc
            .resolve(&PdfValue::reference(id.0, id.1))?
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
                    .dict_value(&node, b"Kids")?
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
                        .map(|kid| (EditDocument::reference_id(kid), Some(id), depth + 1, media)),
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
        if let Some(value) = doc.dict_value(node, key)? {
            let coords = value
                .as_array()
                .filter(|a| a.len() == 4)
                .ok_or_else(|| Error::format("PDF box must have four coordinates"))?;
            let mut values = [0.; 4];
            for (dst, v) in values.iter_mut().zip(coords) {
                *dst = doc
                    .resolved(v)?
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

/// Check page content before permissive text extraction. The work is done once
/// per page, and a failed or cancelled check never fills the slot.
pub(crate) fn page_content(
    page: &Page<'_>,
    slot: Option<&std::sync::OnceLock<()>>,
    allow_truncated: bool,
    control: Option<&Control<'_>>,
) -> Result<()> {
    check_cancelled(control)?;
    if slot.is_some_and(|cell| cell.get().is_some()) {
        return Ok(());
    }
    contents(page, allow_truncated, control)?;
    if let Some(cell) = slot {
        let _ = cell.set(());
    }
    Ok(())
}

/// Validate every member separately. The text interpreter skips broken array members.
fn contents(page: &Page<'_>, allow_truncated: bool, control: Option<&Control<'_>>) -> Result<()> {
    check_cancelled(control)?;
    if !page.raw().contains_key(b"Contents") {
        return Ok(());
    }
    let invalid = || Error::format("Invalid PDF page content stream");
    let mut truncated = false;
    match page.raw().get::<Object<'_>>(b"Contents") {
        Some(Object::Null(_)) => return Ok(()),
        Some(Object::Stream(stream)) => {
            truncated = validate_stream(&stream, allow_truncated, control)?;
        }
        Some(Object::Array(array)) => {
            let mut total = 0;
            for value in array.iter::<Object<'_>>() {
                check_cancelled(control)?;
                let Object::Stream(s) = value else {
                    return Err(invalid());
                };
                validate_stream(&s, allow_truncated, control)?;
                total += s.decoded_data().map_err(|_| invalid())?.len() + 1;
                if total > Limits::MAX_TEXT {
                    return Err(Error::limit("PDF page content exceeds limit"));
                }
            }
        }
        _ => return Err(invalid()),
    }
    let bytes = page.page_stream().ok_or_else(invalid)?;
    if bytes.len() > Limits::MAX_TEXT {
        return Err(Error::limit("PDF page content exceeds limit"));
    }
    // Validate operators in the same walk that skips inline image bytes.
    // The permissive text interpreter can otherwise silently drop a broken
    // stream or return a partial text layer.
    crate::renderer::inline::validate_text_content(
        bytes,
        &crate::renderer::interpreter::effective_page_resources(page.raw()),
        page.xref(),
        &mut crate::renderer::inline::InlineWork::new(allow_truncated, truncated),
        0,
        control,
    )?;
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
    check_cancelled(control)
}

// The text backend can recover a prefix of a corrupt compressed stream.
// Require a complete zlib stream for content before accepting a partial page.
pub(crate) fn validate_stream(
    stream: &hayro_syntax::object::Stream<'_>,
    allow_truncated: bool,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    if stream.filters().first() != Some(&hayro_syntax::Filter::FlateDecode) {
        return Ok(false);
    }
    validate_flate(&stream.raw_data(), allow_truncated, control)
}

/// Returns true only if the input ended before the zlib end marker.
pub(crate) fn validate_flate(
    data: &[u8],
    allow_truncated: bool,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    use flate2::{Decompress, FlushDecompress, Status};
    let mut decoder = Decompress::new(true);
    let mut buffer = [0; 16384];
    loop {
        check_cancelled(control)?;
        let prev = (decoder.total_in(), decoder.total_out());
        let status = decoder
            .decompress(&data[prev.0 as usize..], &mut buffer, FlushDecompress::None)
            .map_err(|_| Error::format("Invalid compressed PDF content"))?;
        if decoder.total_out() > Limits::MAX_TEXT as u64 {
            return Err(Error::limit("PDF page expansion limit"));
        }
        if status == Status::StreamEnd {
            // Some producers include PDF padding in /Length. Only the six
            // PDF whitespace bytes can follow a complete, checked stream.
            for tail in data[decoder.total_in() as usize..].chunks(buffer.len()) {
                check_cancelled(control)?;
                if !tail.iter().all(|b| matches!(b, 0 | 9 | 10 | 12 | 13 | 32)) {
                    return Err(Error::format("Trailing bytes in compressed PDF content"));
                }
            }
            return Ok(false);
        }
        if prev == (decoder.total_in(), decoder.total_out()) {
            if allow_truncated && prev.0 == data.len() as u64 && prev.1 > 0 {
                return Ok(true);
            }
            return Err(Error::format("Truncated compressed PDF content"));
        }
    }
}

#[cfg(test)]
mod flate_padding {
    use super::validate_flate;
    use exreader_core::error::Status;
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write as _;

    fn compressed() -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"BT /F1 12 Tf (A) Tj ET").unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn accepts_pdf_padding_only_after_checked_end() {
        let mut data = compressed();
        data.extend_from_slice(b"\x00\t\n\x0c\r ");
        assert!(!validate_flate(&data, false, None).unwrap());
        for suffix in [b"\x0b".as_slice(), b"%", b"\x80", compressed().as_slice()] {
            let invalid = [data.as_slice(), suffix].concat();
            for partial in [true, false] {
                assert_eq!(
                    validate_flate(&invalid, partial, None).unwrap_err().status,
                    Status::Format
                );
            }
        }
    }

    #[test]
    fn padding_cannot_repair_corrupt_checksum_or_truncation() {
        let mut data = compressed();
        assert_eq!(
            validate_flate(&data[..data.len() - 2], false, None)
                .unwrap_err()
                .status,
            Status::Format
        );
        *data.last_mut().unwrap() ^= 1;
        data.push(b' ');
        assert_eq!(
            validate_flate(&data, false, None).unwrap_err().status,
            Status::Format
        );
    }
}
