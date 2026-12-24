// SPDX-License-Identifier: MIT

//! PDF prefix inspection (`exr_pdf_inspect_linearized`) and strict header checks.

use exreader_core::error::{Error, Limits, Result};
use exreader_core::fixed::LinearizedInfo;
use lopdf::{Document, Object};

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
    let Some(obj_pos) = find_subslice(prefix, b"obj") else {
        return Ok(LinearizedInfo::default());
    };
    let after_obj = &prefix[obj_pos + 3..];
    let Some(dict_start) = find_subslice(after_obj, b"<<") else {
        return Ok(LinearizedInfo::default());
    };
    let dict_region = &after_obj[dict_start..];
    let Some(dict_end) = find_subslice(dict_region, b">>") else {
        return Ok(LinearizedInfo::default());
    };
    let dict_bytes = &dict_region[..dict_end + 2];
    if find_subslice(dict_bytes, b"/Linearized").is_none() {
        return Ok(LinearizedInfo::default());
    }

    let text = String::from_utf8_lossy(dict_bytes);
    let file_length = parse_dict_u64(&text, "/L").unwrap_or(0);
    let first_page_end = parse_dict_u64(&text, "/E").unwrap_or(0);
    let main_xref = parse_dict_u64(&text, "/T").unwrap_or(0);
    let first_page_object = parse_dict_u64(&text, "/O").unwrap_or(0) as u32;
    let page_count = parse_dict_u64(&text, "/N").unwrap_or(0) as u32;
    let first_page_index = parse_dict_u64(&text, "/P").unwrap_or(0) as u32;
    let (hint_offset, hint_length) = parse_dict_pair(&text, "/H").unwrap_or((0, 0));

    Ok(LinearizedInfo {
        linearized: true,
        file_length,
        hint_offset,
        hint_length,
        first_page_end,
        main_xref,
        first_page_object,
        page_count,
        first_page_index,
    })
}

/// Extract raw `/Encrypt` and `/Info` summary via `lopdf` when available.
pub(crate) struct TrailerSummary {
    pub(crate) encrypted: bool,
    pub(crate) revision: u32,
    pub(crate) key_bits: u32,
    pub(crate) permissions: u32,
    pub(crate) metadata_encrypted: bool,
    pub(crate) raw_info: Vec<(Vec<u8>, Vec<u8>)>,
}

pub(crate) fn inspect_trailer(bytes: &[u8]) -> Option<TrailerSummary> {
    let doc = Document::load_mem(bytes).ok()?;
    let mut summary = TrailerSummary {
        encrypted: false,
        revision: 0,
        key_bits: 0,
        permissions: u32::MAX,
        metadata_encrypted: false,
        raw_info: Vec::new(),
    };

    if let Ok(enc_obj) = doc.trailer.get(b"Encrypt")
        && let Some(enc_dict) = resolve_dict(&doc, enc_obj)
    {
        summary.encrypted = true;
        if let Ok(r) = enc_dict.get(b"R").and_then(Object::as_i64) {
            summary.revision = r.max(0) as u32;
        }
        let len_bits = enc_dict
            .get(b"Length")
            .and_then(Object::as_i64)
            .ok()
            .filter(|&v| v > 0)
            .map_or_else(
                || match summary.revision {
                    2 => 40,
                    5 | 6 => 256,
                    _ => 128,
                },
                |v| v as u32,
            );
        summary.key_bits = len_bits;
        if let Ok(p) = enc_dict.get(b"P").and_then(Object::as_i64) {
            summary.permissions = p as i32 as u32;
        }
        summary.metadata_encrypted = enc_dict
            .get(b"EncryptMetadata")
            .and_then(Object::as_bool)
            .unwrap_or(true);
    }

    if let Ok(info_obj) = doc.trailer.get(b"Info")
        && let Some(info_dict) = resolve_dict(&doc, info_obj)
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
            if let Ok(val) = info_dict.get(key)
                && let Some(raw) = resolve_string_bytes(&doc, val)
            {
                summary.raw_info.push((key.to_vec(), raw));
            }
        }
    }

    Some(summary)
}

fn resolve_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a lopdf::Dictionary> {
    match obj {
        Object::Dictionary(d) => Some(d),
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        _ => None,
    }
}

fn resolve_string_bytes(doc: &Document, obj: &Object) -> Option<Vec<u8>> {
    match obj {
        Object::String(bytes, _) => Some(bytes.clone()),
        Object::Reference(id) => doc
            .get_object(*id)
            .ok()
            .and_then(|o| o.as_str().ok().map(<[u8]>::to_vec)),
        _ => None,
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_dict_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut start = 0;
    while let Some(rel) = text[start..].find(key) {
        let idx = start + rel;
        let after = &text[idx + key.len()..];
        let next = after.as_bytes().first().copied();
        if next.is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'[' | b'<' | b'(' | b'/')) {
            return Some(after.trim_start());
        }
        start = idx + key.len();
    }
    None
}

fn parse_dict_u64(text: &str, key: &str) -> Option<u64> {
    let after_ws = find_dict_value(text, key)?;
    let digits: String = after_ws.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u64>().ok()
}

fn parse_dict_pair(text: &str, key: &str) -> Option<(u64, u64)> {
    let rest = find_dict_value(text, key)?;
    let inner = rest.strip_prefix('[')?;
    let end = inner.find(']')?;
    let mut nums = inner[..end]
        .split_whitespace()
        .filter_map(|t| t.parse::<u64>().ok());
    Some((nums.next()?, nums.next()?))
}
