// SPDX-License-Identifier: MIT

//! Strict ISO 32000-1 inline image (`BI ... ID ... EI`) parser and lossless
//! filter decoder (ASCIIHex, ASCII85, Flate with PNG/TIFF predictors, LZW,
//! RunLength, JPEG EOI framing, and strict CCITT framing).

use std::collections::HashSet;

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use hayro_syntax::object::{Dict, Object, Stream};
use hayro_syntax::reader::{Readable, Reader, ReaderContext, ReaderExt};

use super::ccitt::{self, CcittParams};
use super::color::ColorSpace;
use super::profile::Profiles;

/// Parsed inline image serialized as a synthetic PDF stream ready for `image::decode`.
pub(crate) struct ParsedInline {
    /// Complete `<< ... /Length N >>\nstream\n...\nendstream` buffer.
    pub stream_bytes: Vec<u8>,
    /// Number of bytes consumed from the input slice starting right after `BI`.
    pub consumed: usize,
}

impl ParsedInline {
    pub(crate) fn as_stream(&self) -> Option<Stream<'_>> {
        let ctx = ReaderContext::dummy();
        let mut r = Reader::new(&self.stream_bytes);
        Stream::read_indirect(&mut r, &ctx)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineFilter {
    AsciiHex,
    Ascii85,
    Flate,
    RunLength,
    Lzw,
    Ccitt,
    Dct,
}

fn bad(msg: &str) -> Error {
    Error::format(format!("Invalid PDF inline image: {msg}"))
}

fn is_ws(b: u8) -> bool {
    matches!(b, 0x00 | 0x09 | 0x0a | 0x0c | 0x0d | 0x20)
}

fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn skip_ws_and_comments(data: &[u8], pos: &mut usize) {
    while *pos < data.len() {
        let b = data[*pos];
        if is_ws(b) {
            *pos += 1;
        } else if b == b'%' {
            while *pos < data.len() && data[*pos] != b'\n' && data[*pos] != b'\r' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
}

/// Canonicalize inline dictionary key abbreviations so duplicate aliases
/// (like `/W` and `/Width`) are detected and rejected.
fn canonical_key(key: &[u8]) -> &[u8] {
    match key {
        b"W" => b"Width",
        b"H" => b"Height",
        b"BPC" => b"BitsPerComponent",
        b"CS" => b"ColorSpace",
        b"F" => b"Filter",
        b"DP" => b"DecodeParms",
        b"D" => b"Decode",
        b"I" => b"Interpolate",
        b"IM" => b"ImageMask",
        other => other,
    }
}

fn parse_filter_name(name: &[u8]) -> Result<InlineFilter> {
    match name {
        b"AHx" | b"ASCIIHexDecode" => Ok(InlineFilter::AsciiHex),
        b"A85" | b"ASCII85Decode" => Ok(InlineFilter::Ascii85),
        b"Fl" | b"FlateDecode" => Ok(InlineFilter::Flate),
        b"RL" | b"RunLengthDecode" => Ok(InlineFilter::RunLength),
        b"LZW" | b"LZWDecode" => Ok(InlineFilter::Lzw),
        b"CCF" | b"CCITTFaxDecode" => Ok(InlineFilter::Ccitt),
        b"DCT" | b"DCTDecode" => Ok(InlineFilter::Dct),
        _ => Err(Error::unsupported("Unsupported PDF inline image filter")),
    }
}

/// Scan a single PDF direct object inside an inline image dictionary, rejecting
/// indirect references (`N G R`) anywhere inside values or nested arrays/dicts.
fn scan_direct_object(data: &[u8], pos: &mut usize, depth: usize) -> Result<usize> {
    if depth > 16 {
        return Err(bad("dictionary nesting too deep"));
    }
    skip_ws_and_comments(data, pos);
    let start = *pos;
    if start >= data.len() {
        return Err(bad("unexpected end of inline dictionary"));
    }
    match data[start] {
        b'/' => {
            *pos += 1;
            while *pos < data.len() && !is_ws(data[*pos]) && !is_delim(data[*pos]) {
                *pos += 1;
            }
            Ok(start)
        }
        b'(' => {
            *pos += 1;
            let mut parens = 1usize;
            while *pos < data.len() && parens > 0 {
                match data[*pos] {
                    b'\\' => *pos = (*pos + 2).min(data.len()),
                    b'(' => {
                        parens += 1;
                        *pos += 1;
                    }
                    b')' => {
                        parens -= 1;
                        *pos += 1;
                    }
                    _ => *pos += 1,
                }
            }
            if parens != 0 {
                return Err(bad("unterminated string"));
            }
            Ok(start)
        }
        b'<' => {
            if data.get(start + 1) == Some(&b'<') {
                *pos += 2;
                loop {
                    skip_ws_and_comments(data, pos);
                    if data.get(*pos..*pos + 2) == Some(b">>") {
                        *pos += 2;
                        break;
                    }
                    if *pos >= data.len() || data[*pos] != b'/' {
                        return Err(bad("expected name key in nested dictionary"));
                    }
                    scan_direct_object(data, pos, depth + 1)?;
                    scan_direct_object(data, pos, depth + 1)?;
                }
                Ok(start)
            } else {
                *pos += 1;
                while *pos < data.len() && data[*pos] != b'>' {
                    *pos += 1;
                }
                if *pos >= data.len() {
                    return Err(bad("unterminated hex string"));
                }
                *pos += 1;
                Ok(start)
            }
        }
        b'[' => {
            *pos += 1;
            loop {
                skip_ws_and_comments(data, pos);
                if *pos >= data.len() {
                    return Err(bad("unterminated array"));
                }
                if data[*pos] == b']' {
                    *pos += 1;
                    break;
                }
                let tok_start = *pos;
                scan_direct_object(data, pos, depth + 1)?;
                if &data[tok_start..*pos] == b"R" {
                    return Err(bad("indirect reference not allowed in inline image"));
                }
            }
            Ok(start)
        }
        b'%' => Err(bad("unexpected comment")),
        _ => {
            while *pos < data.len() && !is_ws(data[*pos]) && !is_delim(data[*pos]) {
                *pos += 1;
            }
            if *pos == start {
                return Err(bad("unexpected token in inline dictionary"));
            }
            let tok = &data[start..*pos];
            if tok == b"R" {
                return Err(bad("indirect reference not allowed in inline image"));
            }
            Ok(start)
        }
    }
}

/// Parse an inline image starting immediately AFTER the `BI` keyword.
pub(crate) fn parse_inline_image(
    after_bi: &[u8],
    resources: &Dict<'_>,
    profiles: &mut Profiles,
    control: Option<&Control<'_>>,
) -> Result<ParsedInline> {
    check_cancelled(control)?;
    let mut pos = 0usize;
    let mut dict_bytes = Vec::with_capacity(128);
    let mut clean_dict_entries = Vec::with_capacity(128);
    dict_bytes.extend_from_slice(b"<< ");
    let mut seen_keys: HashSet<Vec<u8>> = HashSet::new();
    let mut found_id = false;

    while pos < after_bi.len() {
        skip_ws_and_comments(after_bi, &mut pos);
        if pos >= after_bi.len() {
            return Err(bad("missing ID operator"));
        }
        if after_bi.get(pos..pos + 2) == Some(b"ID")
            && after_bi
                .get(pos + 2)
                .is_none_or(|&b| is_ws(b) || is_delim(b))
        {
            pos += 2;
            found_id = true;
            break;
        }
        if after_bi[pos] != b'/' {
            return Err(bad("expected name key before ID"));
        }
        let key_start = pos;
        scan_direct_object(after_bi, &mut pos, 0)?;
        let key_raw = &after_bi[key_start + 1..pos];
        let canon = canonical_key(key_raw).to_vec();
        if !seen_keys.insert(canon.clone()) {
            return Err(bad("duplicate key in inline image dictionary"));
        }
        let val_start = scan_direct_object(after_bi, &mut pos, 0)?;
        let val_end = pos;
        // Reject indirect reference `N G R` at top-level value position.
        {
            let mut probe = pos;
            skip_ws_and_comments(after_bi, &mut probe);
            let mut n2 = probe;
            while n2 < after_bi.len() && !is_ws(after_bi[n2]) && !is_delim(after_bi[n2]) {
                n2 += 1;
            }
            if n2 > probe && after_bi[probe..n2].iter().all(u8::is_ascii_digit) {
                let mut probe2 = n2;
                skip_ws_and_comments(after_bi, &mut probe2);
                if after_bi.get(probe2) == Some(&b'R')
                    && after_bi
                        .get(probe2 + 1)
                        .is_none_or(|&b| is_ws(b) || is_delim(b))
                {
                    return Err(bad("indirect reference not allowed in inline image"));
                }
            }
        }
        dict_bytes.extend_from_slice(&after_bi[key_start..val_end]);
        dict_bytes.push(b' ');
        if canon != b"Filter" && canon != b"DecodeParms" && canon != b"Length" {
            clean_dict_entries.extend_from_slice(&after_bi[key_start..val_end]);
            clean_dict_entries.push(b' ');
        }
        let _ = val_start;
    }
    if !found_id {
        return Err(bad("missing ID operator"));
    }
    dict_bytes.extend_from_slice(b">>");

    // Single whitespace separator after ID (CRLF counts as one EOL separator).
    let Some(&sep) = after_bi.get(pos) else {
        return Err(bad("missing data after ID"));
    };
    if !is_ws(sep) {
        return Err(bad("ID must be followed by whitespace"));
    }
    pos += 1;
    if sep == b'\r' && after_bi.get(pos) == Some(&b'\n') {
        pos += 1;
    }

    let dict = Reader::new(&dict_bytes)
        .read_without_context::<Dict<'_>>()
        .ok_or_else(|| bad("malformed inline image dictionary"))?;

    // Extract required fields to frame the data strictly.
    let get_u32 = |long: &[u8], short: &[u8]| -> Result<Option<u32>> {
        let obj = dict
            .get::<Object<'_>>(long)
            .or_else(|| dict.get::<Object<'_>>(short));
        match obj {
            None | Some(Object::Null(_)) => Ok(None),
            Some(Object::Number(n)) => {
                let v = n.as_f64();
                if !v.is_finite() || v.fract() != 0.0 || v < 0.0 || v > f64::from(i32::MAX) {
                    return Err(bad("invalid integer"));
                }
                Ok(Some(v as u32))
            }
            Some(_) => Err(bad("invalid integer")),
        }
    };
    let width = get_u32(b"Width", b"W")?.ok_or_else(|| bad("missing Width"))?;
    let height = get_u32(b"Height", b"H")?.ok_or_else(|| bad("missing Height"))?;
    if width == 0 || height == 0 {
        return Err(bad("zero dimensions"));
    }
    let image_mask = match dict
        .get::<Object<'_>>(b"ImageMask")
        .or_else(|| dict.get::<Object<'_>>(b"IM"))
    {
        None | Some(Object::Null(_)) => false,
        Some(Object::Boolean(v)) => v,
        Some(_) => return Err(bad("invalid ImageMask")),
    };
    let bpc = match get_u32(b"BitsPerComponent", b"BPC")? {
        Some(v) => {
            if !matches!(v, 1 | 2 | 4 | 8 | 16) {
                return Err(bad("invalid BitsPerComponent"));
            }
            if image_mask && v != 1 {
                return Err(bad("ImageMask requires BitsPerComponent 1"));
            }
            v
        }
        None if image_mask => 1,
        None => return Err(bad("missing BitsPerComponent")),
    };

    // Parse filter list (if any).
    let filters = parse_filters(&dict)?;
    let dp_list = parse_decode_parms(&dict, filters.len())?;

    let payload = &after_bi[pos..];
    let (raw_payload_len, data, is_dct) = if filters.is_empty() {
        let components = if image_mask {
            1usize
        } else {
            let cs_obj = dict
                .get::<Object<'_>>(b"ColorSpace")
                .or_else(|| dict.get::<Object<'_>>(b"CS"))
                .ok_or_else(|| bad("missing ColorSpace"))?;
            let cs = ColorSpace::from_inline(&cs_obj, resources, profiles, control)?;
            if matches!(cs, ColorSpace::Pattern { .. }) {
                return Err(bad("Pattern color space not allowed"));
            }
            cs.num_components()
        };
        let stride = (width as usize * components * bpc as usize).div_ceil(8);
        let needed = stride
            .checked_mul(height as usize)
            .ok_or_else(|| Error::limit("Inline image size overflow"))?;
        if needed as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("Inline image exceeds limit"));
        }
        if payload.len() < needed {
            return Err(bad("truncated raw inline image data"));
        }
        (needed, payload[..needed].to_vec(), false)
    } else {
        decode_filter_chain(payload, &filters, &dp_list, width, height, control)?
    };

    pos += raw_payload_len;
    // Filtered data delimits itself, so EI may follow directly. Raw samples
    // need whitespace in between.
    if filters.is_empty() && !after_bi.get(pos).is_some_and(|&b| is_ws(b)) {
        return Err(bad("missing whitespace before EI"));
    }
    while pos < after_bi.len() && is_ws(after_bi[pos]) {
        pos += 1;
    }
    if after_bi.get(pos..pos + 2) != Some(b"EI") {
        return Err(bad("missing EI terminator"));
    }
    pos += 2;
    if let Some(&next) = after_bi.get(pos)
        && !is_ws(next)
        && !is_delim(next)
    {
        return Err(bad("EI must be followed by whitespace or delimiter"));
    }

    let mut stream_bytes = Vec::with_capacity(clean_dict_entries.len() + data.len() + 64);
    stream_bytes.extend_from_slice(b"<< ");
    stream_bytes.extend_from_slice(&clean_dict_entries);
    if is_dct {
        stream_bytes.extend_from_slice(b"/Filter /DCTDecode ");
    }
    stream_bytes.extend_from_slice(format!("/Length {} >>\nstream\n", data.len()).as_bytes());
    stream_bytes.extend_from_slice(&data);
    stream_bytes.extend_from_slice(b"\nendstream");

    Ok(ParsedInline {
        stream_bytes,
        consumed: pos,
    })
}

fn parse_filters(dict: &Dict<'_>) -> Result<Vec<InlineFilter>> {
    let obj = dict
        .get::<Object<'_>>(b"Filter")
        .or_else(|| dict.get::<Object<'_>>(b"F"));
    match obj {
        None | Some(Object::Null(_)) => Ok(Vec::new()),
        Some(Object::Name(n)) => Ok(vec![parse_filter_name(n.as_ref())?]),
        Some(Object::Array(a)) => {
            let mut out = Vec::new();
            for item in a.iter::<Object<'_>>() {
                let Object::Name(n) = item else {
                    return Err(bad("non-name in Filter array"));
                };
                out.push(parse_filter_name(n.as_ref())?);
            }
            if out.is_empty() {
                return Err(bad("empty Filter array"));
            }
            Ok(out)
        }
        Some(_) => Err(bad("invalid Filter entry")),
    }
}

fn parse_decode_parms<'a>(dict: &Dict<'a>, count: usize) -> Result<Vec<Option<Dict<'a>>>> {
    let obj = dict
        .get::<Object<'a>>(b"DecodeParms")
        .or_else(|| dict.get::<Object<'a>>(b"DP"));
    match obj {
        None | Some(Object::Null(_)) => Ok(vec![None; count]),
        Some(Object::Dict(d)) => {
            let mut v = vec![None; count.max(1)];
            v[0] = Some(d);
            Ok(v)
        }
        Some(Object::Array(a)) => {
            let mut out = Vec::new();
            for item in a.iter::<Object<'a>>() {
                match item {
                    Object::Null(_) => out.push(None),
                    Object::Dict(d) => out.push(Some(d)),
                    _ => return Err(bad("invalid DecodeParms entry")),
                }
            }
            while out.len() < count {
                out.push(None);
            }
            Ok(out)
        }
        Some(_) => Err(bad("invalid DecodeParms")),
    }
}

fn decode_filter_chain(
    payload: &[u8],
    filters: &[InlineFilter],
    dp_list: &[Option<Dict<'_>>],
    width: u32,
    height: u32,
    control: Option<&Control<'_>>,
) -> Result<(usize, Vec<u8>, bool)> {
    // Stage 0 frames the data in the content stream and returns (consumed, stage0_output, is_dct).
    let (consumed, mut cur, mut is_dct) = decode_single_framed(
        payload,
        filters[0],
        dp_list.first().and_then(|d| d.as_ref()),
        width,
        height,
        control,
    )?;
    for (idx, &filter) in filters.iter().enumerate().skip(1) {
        if is_dct {
            return Err(bad("DCTDecode must be final filter"));
        }
        let dp = dp_list.get(idx).and_then(|d| d.as_ref());
        let (_, next, dct) = decode_single_framed(&cur, filter, dp, width, height, control)?;
        cur = next;
        is_dct = dct;
    }
    Ok((consumed, cur, is_dct))
}

fn decode_single_framed(
    data: &[u8],
    filter: InlineFilter,
    dp: Option<&Dict<'_>>,
    width: u32,
    height: u32,
    control: Option<&Control<'_>>,
) -> Result<(usize, Vec<u8>, bool)> {
    check_cancelled(control)?;
    match filter {
        InlineFilter::AsciiHex => {
            let mut digits = Vec::new();
            let mut pos = 0usize;
            let mut found_eod = false;
            while pos < data.len() {
                let b = data[pos];
                pos += 1;
                if b == b'>' {
                    found_eod = true;
                    break;
                }
                if is_ws(b) {
                    continue;
                }
                let d = char::from(b)
                    .to_digit(16)
                    .ok_or_else(|| bad("invalid ASCIIHex digit"))?;
                digits.push(d as u8);
            }
            if !found_eod {
                return Err(bad("ASCIIHexDecode missing '>' EOD"));
            }
            let out: Vec<u8> = digits
                .chunks(2)
                .map(|c| (c[0] << 4) | c.get(1).copied().unwrap_or(0))
                .collect();
            Ok((pos, out, false))
        }
        InlineFilter::Ascii85 => {
            let mut out = Vec::new();
            let mut group = [0u32; 5];
            let mut g_len = 0usize;
            let mut pos = 0usize;
            let mut found_eod = false;
            while pos < data.len() {
                let b = data[pos];
                pos += 1;
                if is_ws(b) {
                    continue;
                }
                if b == b'~' {
                    if data.get(pos) == Some(&b'>') {
                        pos += 1;
                        found_eod = true;
                        break;
                    }
                    return Err(bad("invalid ASCII85 terminator"));
                }
                if b == b'z' {
                    if g_len != 0 {
                        return Err(bad("ASCII85 'z' inside group"));
                    }
                    out.extend_from_slice(&[0, 0, 0, 0]);
                    continue;
                }
                if !(b'!'..=b'u').contains(&b) {
                    return Err(bad("invalid ASCII85 byte"));
                }
                group[g_len] = u32::from(b - b'!');
                g_len += 1;
                if g_len == 5 {
                    let mut acc = 0u64;
                    for &d in &group {
                        acc = acc * 85 + u64::from(d);
                    }
                    if acc > u64::from(u32::MAX) {
                        return Err(bad("ASCII85 overflow"));
                    }
                    out.extend_from_slice(&(acc as u32).to_be_bytes());
                    g_len = 0;
                }
            }
            if !found_eod {
                return Err(bad("ASCII85 missing '~>' EOD"));
            }
            if g_len == 1 {
                return Err(bad("ASCII85 trailing single byte"));
            }
            if g_len > 1 {
                for slot in &mut group[g_len..] {
                    *slot = 84;
                }
                let mut acc = 0u64;
                for &d in &group {
                    acc = acc * 85 + u64::from(d);
                }
                if acc > u64::from(u32::MAX) {
                    return Err(bad("ASCII85 overflow"));
                }
                let bytes = (acc as u32).to_be_bytes();
                out.extend_from_slice(&bytes[..g_len - 1]);
            }
            Ok((pos, out, false))
        }
        InlineFilter::Flate => {
            use flate2::{Decompress, FlushDecompress, Status};
            let mut dec = Decompress::new(true);
            let mut out = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                check_cancelled(control)?;
                let in_before = dec.total_in() as usize;
                let out_before = dec.total_out();
                let st = dec
                    .decompress(&data[in_before..], &mut buf, FlushDecompress::None)
                    .map_err(|_| bad("corrupt FlateDecode stream"))?;
                let produced = (dec.total_out() - out_before) as usize;
                out.extend_from_slice(&buf[..produced]);
                if out.len() as u64 > Limits::MAX_INPUT {
                    return Err(Error::limit("FlateDecode expansion limit"));
                }
                if st == Status::StreamEnd {
                    let consumed = dec.total_in() as usize;
                    let unpredicted = apply_predictor(out, dp)?;
                    return Ok((consumed, unpredicted, false));
                }
                if dec.total_in() as usize == in_before && produced == 0 {
                    return Err(bad("truncated FlateDecode stream"));
                }
            }
        }
        InlineFilter::RunLength => {
            let mut out = Vec::new();
            let mut pos = 0usize;
            while pos < data.len() {
                let len = data[pos];
                pos += 1;
                if len == 128 {
                    return Ok((pos, out, false));
                }
                if len < 128 {
                    let n = usize::from(len) + 1;
                    if pos + n > data.len() {
                        return Err(bad("truncated RunLengthDecode literal"));
                    }
                    out.extend_from_slice(&data[pos..pos + n]);
                    pos += n;
                } else {
                    let n = 257 - usize::from(len);
                    if pos >= data.len() {
                        return Err(bad("truncated RunLengthDecode repeat"));
                    }
                    let b = data[pos];
                    pos += 1;
                    out.resize(out.len() + n, b);
                }
                if out.len() as u64 > Limits::MAX_INPUT {
                    return Err(Error::limit("RunLengthDecode expansion limit"));
                }
            }
            Err(bad("RunLengthDecode missing 0x80 EOD"))
        }
        InlineFilter::Lzw => {
            let early_change = dp
                .and_then(|d| d.get::<i32>(b"EarlyChange"))
                .is_none_or(|v| v != 0);
            let (consumed, decoded) = decode_lzw_framed(data, early_change, control)?;
            let unpredicted = apply_predictor(decoded, dp)?;
            Ok((consumed, unpredicted, false))
        }
        InlineFilter::Dct => {
            let consumed = frame_jpeg(data, None)?;
            Ok((consumed, data[..consumed].to_vec(), true))
        }
        InlineFilter::Ccitt => {
            let params = CcittParams::from_dict(dp)?;
            if params.columns < width {
                return Err(bad("CCITT columns < width"));
            }
            // Locate candidate `EI` boundaries or decode directly with inline=true.
            // Note: ccitt::decode with inline=true enforces the RTC/EOFB terminator
            // when EndOfBlock is true and returns EXR_FORMAT on truncated data.
            let end = find_ccitt_ei(data).ok_or_else(|| bad("missing EI after CCITT data"))?;
            let decoded = ccitt::decode(&data[..end], &params, height, true, control)?;
            Ok((end, decoded, false))
        }
    }
}

fn find_ccitt_ei(data: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 2 <= data.len() {
        if &data[i..i + 2] == b"EI"
            && (i == 0 || is_ws(data[i - 1]))
            && data.get(i + 2).is_none_or(|&b| is_ws(b) || is_delim(b))
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Frame a JPEG codestream strictly from SOI (`FF D8`) through real EOI (`FF D9`),
/// properly skipping length-prefixed APP/COM/DQT/DHT/SOF segments and byte-stuffed
/// `FF 00` / `FF D0..D7` markers inside entropy-coded scans (including progressive).
pub(super) fn frame_jpeg(
    data: &[u8],
    expected: Option<(u32, u32, Option<usize>)>,
) -> Result<usize> {
    if data.len() < 4 || data[0] != 0xff || data[1] != 0xd8 {
        return Err(bad("DCTDecode stream does not start with JPEG SOI"));
    }
    let mut pos = 2usize;
    let mut in_scan = false;
    while pos < data.len() {
        if in_scan {
            // Inside entropy-coded scan: scan until 0xFF followed by non-0x00, non-RST.
            while pos < data.len() && data[pos] != 0xff {
                pos += 1;
            }
            if pos >= data.len() {
                return Err(bad("truncated JPEG entropy scan"));
            }
            let ff_start = pos;
            while pos < data.len() && data[pos] == 0xff {
                pos += 1;
            }
            if pos >= data.len() {
                return Err(bad("truncated JPEG marker in scan"));
            }
            let next = data[pos];
            if next == 0x00 || (0xd0..=0xd7).contains(&next) {
                pos += 1;
            } else if next == 0xd9 {
                return Ok(pos + 1);
            } else {
                // Another marker (e.g., DHT/SOS in progressive JPEG): rewind to FF.
                pos = ff_start;
                in_scan = false;
            }
            continue;
        }
        if data[pos] != 0xff {
            return Err(bad("malformed JPEG marker"));
        }
        while pos < data.len() && data[pos] == 0xff {
            pos += 1;
        }
        if pos >= data.len() {
            return Err(bad("truncated JPEG marker"));
        }
        let marker = data[pos];
        pos += 1;
        match marker {
            0xd9 => return Ok(pos),         // EOI
            0xd8 | 0x01 | 0xd0..=0xd7 => {} // Standalone markers
            _ => {
                if pos + 2 > data.len() {
                    return Err(bad("truncated JPEG segment length"));
                }
                let seg_len = usize::from(u16::from_be_bytes([data[pos], data[pos + 1]]));
                if seg_len < 2 || pos + seg_len > data.len() {
                    return Err(bad("invalid JPEG segment length"));
                }
                if let Some((width, height, components)) = expected
                    && matches!(marker,0xc0..=0xc3|0xc5..=0xc7|0xc9..=0xcb|0xcd..=0xcf)
                {
                    if seg_len < 8 {
                        return Err(bad("truncated JPEG frame header"));
                    }
                    let dimension = |at: usize| {
                        u32::from(u16::from_be_bytes([data[pos + at], data[pos + at + 1]]))
                    };
                    if dimension(3) != height
                        || dimension(5) != width
                        || components.is_some_and(|n| n != usize::from(data[pos + 7]))
                    {
                        return Err(bad("JPEG frame dimensions or components disagree with PDF"));
                    }
                    // Geometry validation does not require scanning compressed pixels.
                    return Ok(pos + seg_len);
                }
                pos += seg_len;
                // Start of Scan (SOS) enters entropy-coded data.
                in_scan = marker == 0xda;
            }
        }
    }
    Err(bad("JPEG missing EOI marker"))
}

fn decode_lzw_framed(
    data: &[u8],
    early_change: bool,
    control: Option<&Control<'_>>,
) -> Result<(usize, Vec<u8>)> {
    let mut bit_pos = 0usize;
    let total_bits = data.len() * 8;
    let mut read_code = |bits: usize| -> Result<u16> {
        if bit_pos + bits > total_bits {
            return Err(bad("truncated LZWDecode stream"));
        }
        let mut val = 0u32;
        for _ in 0..bits {
            let b = data[bit_pos / 8];
            let shift = 7 - (bit_pos % 8);
            val = (val << 1) | u32::from((b >> shift) & 1);
            bit_pos += 1;
        }
        Ok(val as u16)
    };

    let mut table: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).collect();
    table.push(Vec::new()); // 256 = clear
    table.push(Vec::new()); // 257 = EOD
    let mut code_size = 9usize;
    let mut prev: Option<Vec<u8>> = None;
    let mut out = Vec::new();
    let adjust = usize::from(early_change);

    loop {
        check_cancelled(control)?;
        let code = read_code(code_size)?;
        if code == 257 {
            let consumed = bit_pos.div_ceil(8);
            return Ok((consumed, out));
        }
        if code == 256 {
            table.truncate(258);
            code_size = 9;
            prev = None;
            continue;
        }
        let entry = if (code as usize) < table.len() {
            table[code as usize].clone()
        } else if code as usize == table.len()
            && let Some(p) = &prev
        {
            let mut e = p.clone();
            e.push(p[0]);
            e
        } else {
            return Err(bad("invalid LZW code"));
        };
        out.extend_from_slice(&entry);
        if out.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("LZWDecode expansion limit"));
        }
        if let Some(p) = &prev
            && table.len() < 4096
        {
            let mut next = p.clone();
            next.push(entry[0]);
            table.push(next);
            let next_len = table.len() + adjust;
            if next_len == (1 << code_size) && code_size < 12 {
                code_size += 1;
            }
        }
        prev = Some(entry);
    }
}

fn apply_predictor(data: Vec<u8>, dp: Option<&Dict<'_>>) -> Result<Vec<u8>> {
    let Some(dp) = dp else { return Ok(data) };
    let predictor = dp.get::<i32>(b"Predictor").unwrap_or(1);
    if predictor <= 1 {
        return Ok(data);
    }
    let colors = dp.get::<i32>(b"Colors").unwrap_or(1).max(1) as usize;
    let bpc = dp.get::<i32>(b"BitsPerComponent").unwrap_or(8).max(1) as usize;
    let columns = dp.get::<i32>(b"Columns").unwrap_or(1).max(1) as usize;
    let bpp = (colors * bpc).div_ceil(8).max(1);
    let row_bytes = (columns * colors * bpc).div_ceil(8);

    if predictor == 2 {
        // TIFF Predictor 2 (horizontal differencing for 8-bit samples).
        if bpc != 8 {
            return Ok(data);
        }
        let mut out = data;
        for row in out.chunks_mut(row_bytes) {
            for i in bpp..row.len() {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
        return Ok(out);
    }
    if (10..=15).contains(&predictor) {
        let stride = row_bytes + 1;
        if row_bytes == 0 || !data.len().is_multiple_of(stride) {
            return Err(bad("invalid PNG predictor row size"));
        }
        let rows = data.len() / stride;
        let mut out = vec![0u8; rows * row_bytes];
        for r in 0..rows {
            let filter = data[r * stride];
            let src = &data[r * stride + 1..(r + 1) * stride];
            let dst_start = r * row_bytes;
            for i in 0..row_bytes {
                let left = if i >= bpp {
                    out[dst_start + i - bpp]
                } else {
                    0
                };
                let up = if r > 0 {
                    out[(r - 1) * row_bytes + i]
                } else {
                    0
                };
                let up_left = if r > 0 && i >= bpp {
                    out[(r - 1) * row_bytes + i - bpp]
                } else {
                    0
                };
                let pred = match filter {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => u8::midpoint(left, up),
                    4 => paeth(left, up, up_left),
                    _ => return Err(bad("unknown PNG predictor filter byte")),
                };
                out[dst_start + i] = src[i].wrapping_add(pred);
            }
        }
        return Ok(out);
    }
    Err(bad("unsupported Predictor value"))
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (i32::from(a), i32::from(b), i32::from(c));
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Work shared by a page and all Forms it paints during validation.
#[derive(Default)]
pub(crate) struct InlineWork {
    decoded: u64,
    operators: usize,
    profiles: Profiles,
    native: bool,
    truncated: bool,
}

impl InlineWork {
    pub(crate) fn new(native: bool, truncated: bool) -> Self {
        Self {
            native,
            truncated,
            ..Self::default()
        }
    }
}

/// Check text and graphics scopes while walking inline images and Form
/// XObjects. Each Form starts a fresh scope and shares the page's work limit.
pub(crate) fn validate_text_content<'doc>(
    content: &[u8],
    resources: &Dict<'doc>,
    xref: &'doc hayro_syntax::xref::XRef,
    work: &mut InlineWork,
    depth: usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    use hayro_syntax::content::Operator;
    if depth > 32 {
        return Err(Error::limit("Form XObject nesting limit exceeded"));
    }
    let mut reader = Reader::new(content);
    let mut operand_count = 0usize;
    let mut last_name: Option<Vec<u8>> = None;
    let mut in_text = false;
    let mut graphics = 0usize;
    let mut compatibility = 0usize;
    let partial = work.truncated && depth == 0;

    loop {
        reader.skip_white_spaces_and_comments();
        let Some(first) = reader.peek_byte() else {
            break;
        };
        if matches!(
            first,
            b'.' | b'+' | b'-' | b'0'..=b'9' | b'/' | b'[' | b'<' | b'('
        ) {
            let start = reader.offset();
            if work.native
                && first == b'('
                && !super::interpreter::literal_complete(&content[start..])
            {
                if partial && in_text {
                    break;
                }
                return Err(Error::format("Unterminated PDF literal string"));
            }
            if let Some(obj) = reader.read_without_context::<Object<'_>>() {
                if let Object::Name(n) = obj {
                    last_name = Some(n.as_ref().to_vec());
                } else {
                    last_name = None;
                }
                operand_count += 1;
                continue;
            }
            reader.jump(start);
        }
        let Some(op) = reader.read_without_context::<Operator<'_>>() else {
            let _ = reader.read_byte();
            continue;
        };
        let op_bytes: &[u8] = &op;
        if matches!(op_bytes, b"true" | b"false" | b"null") {
            operand_count += 1;
            last_name = None;
            continue;
        }
        work.operators += 1;
        if work.operators > Limits::MAX_ITEMS {
            return Err(Error::limit("PDF page operator limit"));
        }
        if work.operators.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        if work.native {
            match op_bytes {
                b"q" | b"Q" | b"BX" | b"EX" | b"BT" | b"ET" if operand_count != 0 => {
                    return Err(Error::format("Unexpected PDF scope operands"));
                }
                b"q" => graphics += 1,
                b"Q" => {
                    graphics = graphics
                        .checked_sub(1)
                        .ok_or_else(|| Error::format("Unmatched PDF graphics restore"))?;
                }
                b"BX" => compatibility += 1,
                b"EX" => {
                    compatibility = compatibility
                        .checked_sub(1)
                        .ok_or_else(|| Error::format("Unmatched PDF compatibility end"))?;
                }
                b"BT" if in_text => return Err(Error::format("Nested PDF text object")),
                b"ET" if !in_text => return Err(Error::format("Unmatched PDF text end")),
                b"Tj" | b"TJ" | b"'" | b"\"" if !in_text => {
                    return Err(Error::format("PDF text outside a text object"));
                }
                _ => {}
            }
            if graphics > 128 || compatibility > 128 {
                return Err(Error::limit("PDF content nesting limit exceeded"));
            }
        }
        match op_bytes {
            b"BT" => in_text = true,
            b"ET" => in_text = false,
            b"BI" => {
                if operand_count != 0 || in_text {
                    return Err(Error::format("Invalid inline image placement"));
                }
                let tail = reader
                    .tail()
                    .ok_or_else(|| Error::format("Truncated inline image"))?;
                let parsed = parse_inline_image(tail, resources, &mut work.profiles, control)?;
                work.decoded = work
                    .decoded
                    .saturating_add(parsed.stream_bytes.len() as u64);
                if work.decoded > Limits::MAX_INPUT {
                    return Err(Error::limit("Inline image decode budget exceeded"));
                }
                let _ = reader.read_bytes(parsed.consumed);
            }
            b"Do" => {
                let object = last_name
                    .as_deref()
                    .and_then(|name| super::interpreter::xobject_reference(xref, resources, name))
                    .and_then(|id| xref.get::<Stream<'doc>>(id));
                if work.native && (in_text || operand_count != 1 || object.is_none()) {
                    return Err(Error::format("Invalid or missing PDF XObject"));
                }
                if let Some(form) = object
                    && form
                        .dict()
                        .get::<hayro_syntax::object::Name<'_>>(b"Subtype")
                        .as_deref()
                        == Some(b"Form")
                {
                    let form_res = form
                        .dict()
                        .get::<Dict<'_>>(b"Resources")
                        .unwrap_or_else(|| resources.clone());
                    if let Ok(data) = form.decoded() {
                        validate_text_content(&data, &form_res, xref, work, depth + 1, control)?;
                    }
                }
            }
            _ => {}
        }
        operand_count = 0;
        last_name = None;
    }
    if work.native && !partial && (in_text || graphics != 0 || compatibility != 0) {
        return Err(Error::format(
            "Unbalanced PDF text, graphics or compatibility state",
        ));
    }
    Ok(())
}
