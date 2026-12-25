// SPDX-License-Identifier: MIT

//! PDF prefix inspection (`exr_pdf_inspect_linearized`) and strict header checks.

use exreader_core::error::{Error, Limits, Result};
use exreader_core::fixed::LinearizedInfo;

/// Inspect the leading dictionary of a PDF prefix for linearization parameters.
///
/// A regular non-linearized PDF returns `Ok(LinearizedInfo { linearized: false, .. })`.
pub fn inspect_linearized(prefix: &[u8]) -> Result<LinearizedInfo> {
    if prefix.is_empty() {
        return Err(Error::argument("Empty PDF prefix"));
    }
    if prefix.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("PDF prefix exceeds 128 MiB"));
    }
    if !prefix.starts_with(b"%PDF-") {
        return Err(Error::format("Missing %PDF- header"));
    }
    Ok(linearization(prefix)?.unwrap_or_default().0)
}

/// Return the byte position immediately after the linearization dictionary.
/// A prefix can end before the initial indirect object is complete.
pub(crate) fn linearization(prefix: &[u8]) -> Result<Option<(LinearizedInfo, usize)>> {
    use crate::edit::{Parser, PdfValue};
    let mut parser = Parser::new(prefix, 0, None);
    if parser.parse_unsigned().is_err()
        || parser.parse_unsigned().is_err()
        || parser.expect_keyword(b"obj").is_err()
    {
        return Ok(None);
    }
    let value = match parser.parse_value(0) {
        Ok(value) => value,
        Err(error) if prefix.windows(11).any(|part| part == b"/Linearized") => return Err(error),
        Err(_) => return Ok(None),
    };
    let Some(dict) = value.as_dict() else {
        return Ok(None);
    };
    let Some(version) = dict.get(b"Linearized") else {
        return Ok(None);
    };
    let invalid = || Error::format("Invalid PDF linearization dictionary");
    if version.as_number() != Some(1.0) {
        return Err(invalid());
    }
    let number = |value: &PdfValue| {
        value
            .as_int()
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(invalid)
    };
    let field = |key: &[u8]| number(dict.get(key).ok_or_else(invalid)?);
    let small = |key: &[u8]| u32::try_from(field(key)?).map_err(|_| invalid());
    let file_length = field(b"L")?;
    let first_page_end = field(b"E")?;
    let main_xref = field(b"T")?;
    let first_page_object = small(b"O")?;
    let page_count = small(b"N")?;
    let first_page_index = if dict.contains(b"P") { small(b"P")? } else { 0 };
    let hints = dict
        .get(b"H")
        .and_then(PdfValue::as_array)
        .ok_or_else(invalid)?;
    if !matches!(hints.len(), 2 | 4)
        || first_page_end == 0
        || first_page_end > file_length
        || main_xref == 0
        || main_xref >= file_length
        || first_page_object == 0
        || first_page_index >= page_count
    {
        return Err(invalid());
    }
    if page_count as usize > Limits::MAX_PAGES {
        return Err(Error::limit("PDF page limit"));
    }
    for pair in hints.as_chunks::<2>().0 {
        if number(&pair[0])?
            .checked_add(number(&pair[1])?)
            .is_none_or(|end| end > file_length)
        {
            return Err(invalid());
        }
    }
    let hint_offset = number(&hints[0])?;
    let hint_length = number(&hints[1])?;
    Ok(Some((
        LinearizedInfo {
            linearized: true,
            file_length,
            hint_offset,
            hint_length,
            first_page_end,
            main_xref,
            first_page_object,
            page_count,
            first_page_index,
        },
        parser.pos,
    )))
}
