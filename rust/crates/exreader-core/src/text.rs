// SPDX-License-Identifier: MIT

//! UTF-8/UTF-16 decoding, boundary helpers, KMP exact search, Unicode-mapped
//! search, URI policy/resolution, metadata entries, and locale-independent decimals.

use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

use crate::error::{Control, Error, Limits, Result, check_cancelled};

/// Physical page progression or paragraph writing direction (`exr_direction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum Direction {
    /// Unspecified / inferred from language or content.
    #[default]
    Auto = 0,
    /// Left-to-right.
    Ltr = 1,
    /// Right-to-left.
    Rtl = 2,
}

/// Format-independent UTF-8 metadata key/value entry (`exr_metadata_entry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataEntry {
    /// Metadata key (for PDF, Dublin Core / XMP URI keys or `exr:*` link keys).
    pub key: String,
    /// Metadata value as UTF-8.
    pub value: String,
}

impl MetadataEntry {
    /// Create a new metadata entry.
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// Options controlling text search semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions {
    /// When `true`, match exact Unicode/byte casing; when `false`, apply full Unicode case folding.
    pub case_sensitive: bool,
    /// When `true`, apply NFKC normalization while mapping match spans back to original bytes.
    pub normalize_unicode: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self::exact()
    }
}

impl SearchOptions {
    /// Exact case-sensitive byte matching (matches original `exr_fixed_text_find` / `exr_document_search`).
    pub fn exact() -> Self {
        Self {
            case_sensitive: true,
            normalize_unicode: false,
        }
    }

    /// Case-insensitive Unicode-mapped matching with NFKC normalization.
    pub fn unicode_insensitive() -> Self {
        Self {
            case_sensitive: false,
            normalize_unicode: true,
        }
    }
}

/// Return `true` when `offset` lies on a UTF-8 scalar boundary in `bytes`.
pub fn is_utf8_boundary(bytes: &[u8], offset: usize) -> bool {
    offset <= bytes.len() && (offset == bytes.len() || (bytes[offset] & 0xc0) != 0x80)
}

/// Advance `offset` to the next valid UTF-8 scalar boundary (or `bytes.len()`).
pub fn round_forward_utf8(bytes: &[u8], mut offset: usize) -> usize {
    if offset > bytes.len() {
        return bytes.len();
    }
    while offset < bytes.len() && (bytes[offset] & 0xc0) == 0x80 {
        offset += 1;
    }
    offset
}

/// Decode UTF-8 or BOM-marked UTF-16LE/BE text matching `exr_decode` in `src/core.c`.
///
/// Rejects truncated UTF-16, unpaired surrogates, invalid UTF-8, and embedded NUL.
/// Normalizes CRLF and CR line endings to LF and enforces `Limits::MAX_TEXT`.
pub fn decode_text(data: &[u8]) -> Result<String> {
    enum Encoding {
        Utf8,
        Utf16Le,
        Utf16Be,
    }
    let (encoding, mut i) = if data.len() >= 2 && data[0] == 0xff && data[1] == 0xfe {
        (Encoding::Utf16Le, 2)
    } else if data.len() >= 2 && data[0] == 0xfe && data[1] == 0xff {
        (Encoding::Utf16Be, 2)
    } else if data.len() >= 3 && data[0] == 0xef && data[1] == 0xbb && data[2] == 0xbf {
        (Encoding::Utf8, 3)
    } else {
        (Encoding::Utf8, 0)
    };

    let mut out = String::with_capacity(data.len().saturating_sub(i).min(Limits::MAX_TEXT));
    let mut prev_cr = false;

    let mut push_char = |ch: char| -> Result<()> {
        if ch == '\0' {
            return Err(Error::encoding("NUL is not text"));
        }
        if ch == '\n' && prev_cr {
            prev_cr = false;
            return Ok(());
        }
        prev_cr = ch == '\r';
        let normalized = if prev_cr { '\n' } else { ch };
        if normalized.len_utf8() > Limits::MAX_TEXT.saturating_sub(out.len()) {
            return Err(Error::limit("Decoded text exceeds limit"));
        }
        out.push(normalized);
        Ok(())
    };

    match encoding {
        Encoding::Utf8 => {
            let text = std::str::from_utf8(&data[i..])
                .map_err(|_| Error::encoding("Invalid UTF-8; use UTF-8 or BOM-marked UTF-16"))?;
            for ch in text.chars() {
                push_char(ch)?;
            }
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let is_le = matches!(encoding, Encoding::Utf16Le);
            while i < data.len() {
                if data.len() - i < 2 {
                    return Err(Error::encoding("Truncated UTF-16"));
                }
                let unit = if is_le {
                    u16::from_le_bytes([data[i], data[i + 1]])
                } else {
                    u16::from_be_bytes([data[i], data[i + 1]])
                };
                i += 2;
                let code = if (0xd800..=0xdbff).contains(&unit) {
                    if data.len() - i < 2 {
                        return Err(Error::encoding("Unpaired UTF-16 surrogate"));
                    }
                    let lo = if is_le {
                        u16::from_le_bytes([data[i], data[i + 1]])
                    } else {
                        u16::from_be_bytes([data[i], data[i + 1]])
                    };
                    i += 2;
                    if !(0xdc00..=0xdfff).contains(&lo) {
                        return Err(Error::encoding("Unpaired UTF-16 surrogate"));
                    }
                    0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(lo) - 0xdc00)
                } else if (0xdc00..=0xdfff).contains(&unit) {
                    return Err(Error::encoding("Unpaired UTF-16 surrogate"));
                } else {
                    u32::from(unit)
                };
                let ch = char::from_u32(code)
                    .ok_or_else(|| Error::encoding("Invalid Unicode scalar value"))?;
                push_char(ch)?;
            }
        }
    }

    Ok(out)
}

/// Reusable linear-time Knuth-Morris-Pratt byte matcher (`exr_kmp_prefix`).
#[derive(Debug, Clone)]
pub struct KmpMatcher {
    pattern: Vec<u8>,
    /// Failure prefix table (at most 4 MiB for 1 MiB query).
    pub prefix: Vec<u32>,
}

impl KmpMatcher {
    /// Build a matcher for a non-empty valid UTF-8 byte sequence up to 1 MiB.
    pub fn new(query: &[u8], control: Option<&Control<'_>>) -> Result<Self> {
        if query.is_empty() {
            return Err(Error::argument("Missing search pattern"));
        }
        if query.len() > Limits::MAX_QUERY {
            return Err(Error::limit("Search query exceeds 1 MiB"));
        }
        check_cancelled(control)?;
        std::str::from_utf8(query).map_err(|_| Error::encoding("Invalid query UTF-8"))?;
        let mut prefix = vec![0u32; query.len()];
        let mut j = 0usize;
        for i in 1..query.len() {
            if i.trailing_zeros() >= 12 {
                check_cancelled(control)?;
            }
            while j > 0 && query[i] != query[j] {
                j = prefix[j - 1] as usize;
            }
            if query[i] == query[j] {
                j += 1;
            }
            prefix[i] = j as u32;
        }
        Ok(Self {
            pattern: query.to_vec(),
            prefix,
        })
    }

    /// Scan `text[from..]` updating cross-chunk state `state`.
    ///
    /// Returns `Ok(Some(end_offset))` on the first match.
    pub fn scan_from(
        &self,
        text: &[u8],
        from: usize,
        state: &mut usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        let mut j = *state;
        for (idx, &byte) in text[from..].iter().enumerate() {
            if idx.trailing_zeros() >= 12 {
                check_cancelled(control)?;
            }
            while j > 0 && byte != self.pattern[j] {
                j = self.prefix[j - 1] as usize;
            }
            if byte == self.pattern[j] {
                j += 1;
            }
            if j == self.pattern.len() {
                *state = j;
                return Ok(Some(from + idx + 1));
            }
        }
        *state = j;
        Ok(None)
    }

    /// Find the first match in `text` starting at `from` (rounded forward to UTF-8).
    pub fn find(
        &self,
        text: &[u8],
        from: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(usize, usize)>> {
        if from > text.len() {
            return Err(Error::argument("Invalid text search"));
        }
        let start_from = round_forward_utf8(text, from);
        if self.pattern.len() > text.len() - start_from {
            return Ok(None);
        }
        let mut state = 0usize;
        Ok(self
            .scan_from(text, start_from, &mut state, control)?
            .map(|end| (end - self.pattern.len(), end)))
    }
}

/// Exact case-sensitive UTF-8 byte search (`exr_find_bytes` in `src/common.c`).
pub fn find_bytes_kmp(
    text: &[u8],
    query: &[u8],
    from: usize,
    control: Option<&Control<'_>>,
) -> Result<Option<(usize, usize)>> {
    if from > text.len() {
        return Err(Error::argument("Invalid text search"));
    }
    let matcher = KmpMatcher::new(query, control)?;
    matcher.find(text, from, control)
}

/// Projected text preserving a mapping from every projected char to its source byte range.
#[derive(Debug, Clone)]
pub(crate) struct MappedText {
    pub(crate) projected: String,
    /// For each byte offset that begins a projected char, store `(byte_len, orig_start, orig_end)`.
    /// Parallel to `projected.chars()`.
    pub(crate) char_map: Vec<(usize, usize, usize)>,
}

impl MappedText {
    pub(crate) fn build(input: &str, base_offset: usize, options: SearchOptions) -> Self {
        let mut projected = String::with_capacity(input.len());
        let mut char_map = Vec::with_capacity(input.len());

        let emit = |out: &mut String,
                    map: &mut Vec<(usize, usize, usize)>,
                    slice: &str,
                    orig_start: usize,
                    orig_end: usize| {
            let abs_start = base_offset + orig_start;
            let abs_end = base_offset + orig_end;
            let iter_chars: Box<dyn Iterator<Item = char>> =
                match (options.normalize_unicode, !options.case_sensitive) {
                    (true, true) => Box::new(slice.nfkc().flat_map(UnicodeCaseFold::case_fold)),
                    (true, false) => Box::new(slice.nfkc()),
                    (false, true) => Box::new(slice.chars().flat_map(UnicodeCaseFold::case_fold)),
                    (false, false) => Box::new(slice.chars()),
                };
            for ch in iter_chars {
                let b = out.len();
                out.push(ch);
                map.push((b, abs_start, abs_end));
            }
        };

        if options.normalize_unicode {
            // Group each starter with its trailing combining marks so canonical
            // reordering/composition keeps exact original byte spans.
            let mut cluster_start = 0usize;
            let mut cluster_open = false;
            for (idx, ch) in input.char_indices() {
                let is_starter = canonical_combining_class(ch) == 0;
                if is_starter && cluster_open {
                    emit(
                        &mut projected,
                        &mut char_map,
                        &input[cluster_start..idx],
                        cluster_start,
                        idx,
                    );
                    cluster_start = idx;
                } else if !cluster_open {
                    cluster_start = idx;
                    cluster_open = true;
                }
            }
            if cluster_open {
                emit(
                    &mut projected,
                    &mut char_map,
                    &input[cluster_start..],
                    cluster_start,
                    input.len(),
                );
            }
        } else {
            for (idx, ch) in input.char_indices() {
                let end = idx + ch.len_utf8();
                emit(&mut projected, &mut char_map, &input[idx..end], idx, end);
            }
        }

        Self {
            projected,
            char_map,
        }
    }

    fn map_range(&self, proj_start: usize, proj_end: usize) -> Option<(usize, usize)> {
        if proj_start >= proj_end || proj_end > self.projected.len() {
            return None;
        }
        let first_idx = self
            .char_map
            .binary_search_by_key(&proj_start, |&(b, _, _)| b)
            .ok()?;
        let last_idx = self
            .char_map
            .partition_point(|&(b, _, _)| b < proj_end)
            .checked_sub(1)?;
        let (_, orig_start, _) = self.char_map[first_idx];
        let (_, _, orig_end) = self.char_map[last_idx];
        Some((orig_start, orig_end))
    }
}

/// Unicode-mapped search with optional full case folding and NFKC normalization.
///
/// Returns exact `[start, end)` UTF-8 byte offsets in the original `text`,
/// preserving ligatures (e.g. `ﬁ` <-> `"fi"`), full casefold expansions
/// (e.g. `ß` <-> `"ss"`), and combining mark sequences (e.g. `e\u{0301}` <-> `é`).
pub fn find_mapped(
    text: &str,
    query: &str,
    from: usize,
    options: SearchOptions,
    control: Option<&Control<'_>>,
) -> Result<Option<(usize, usize)>> {
    if query.is_empty() {
        return Err(Error::argument("Missing search pattern"));
    }
    if query.len() > Limits::MAX_QUERY {
        return Err(Error::limit("Search query exceeds 1 MiB"));
    }
    if from > text.len() {
        return Err(Error::argument("Invalid text search"));
    }
    check_cancelled(control)?;
    if options.case_sensitive && !options.normalize_unicode {
        return find_bytes_kmp(text.as_bytes(), query.as_bytes(), from, control);
    }
    let start_from = round_forward_utf8(text.as_bytes(), from);
    let projected_query = MappedText::build(query, 0, options).projected;
    if projected_query.is_empty() {
        return Ok(None);
    }
    let mapped_text = MappedText::build(&text[start_from..], start_from, options);
    let matcher = KmpMatcher::new(projected_query.as_bytes(), control)?;
    let mut cursor = 0usize;
    while let Some((p_start, p_end)) =
        matcher.find(mapped_text.projected.as_bytes(), cursor, control)?
    {
        if is_utf8_boundary(mapped_text.projected.as_bytes(), p_start)
            && is_utf8_boundary(mapped_text.projected.as_bytes(), p_end)
            && let Some(orig) = mapped_text.map_range(p_start, p_end)
        {
            return Ok(Some(orig));
        }
        cursor = round_forward_utf8(mapped_text.projected.as_bytes(), p_start + 1);
    }
    Ok(None)
}

/// Validate a link URI against EXReader's safe-scheme policy (`src/pdf_navigation.c`).
///
/// Permits only non-empty `https://`, `http://`, and `mailto:` URIs with no
/// control characters, spaces, DEL, or backslashes.
pub fn is_safe_uri(uri: &str) -> bool {
    if uri.bytes().any(|b| b <= 32 || b == 127 || b == b'\\') {
        return false;
    }
    let lower = uri.to_ascii_lowercase();
    for scheme in ["https://", "http://", "mailto:"] {
        if let Some(rest) = lower.strip_prefix(scheme) {
            return !rest.is_empty();
        }
    }
    false
}

/// Percent-decode a URI component, rejecting control bytes and invalid UTF-8 (`exr_uri_decode`).
pub fn uri_decode(input: &str) -> Option<String> {
    if input.len() >= 2048 {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let mut c = bytes[i];
        if c == b'%' {
            if bytes.len() - i < 3 {
                return None;
            }
            let a = hex_digit(bytes[i + 1])?;
            let b = hex_digit(bytes[i + 2])?;
            c = a * 16 + b;
            i += 2;
        }
        if c < 32 || c == 127 {
            return None;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// Resolve a relative virtual archive/document path (`exr_resolve_path`).
pub fn resolve_path(base: &str, href: &str) -> Option<String> {
    let href_part = href.split('#').next().unwrap_or("");
    if href_part.contains('?') {
        return None;
    }
    let decoded = uri_decode(href_part)?;
    if decoded.starts_with('/') || decoded.contains(':') || decoded.contains('\\') {
        return None;
    }
    let mut joined = String::new();
    if decoded.is_empty() {
        joined.push_str(base);
    } else if let Some(pos) = base.rfind('/') {
        joined.push_str(&base[..=pos]);
    }
    joined.push_str(&decoded);
    if joined.len() >= 2048 {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop()?;
            continue;
        }
        if parts.len() >= 256 {
            return None;
        }
        parts.push(seg);
    }
    let resolved = parts.join("/");
    if resolved.is_empty() || resolved.len() >= 2048 {
        return None;
    }
    Some(resolved)
}

/// Parse the longest locale-independent decimal prefix (`exr_strtod` semantics).
pub fn parse_decimal_prefix(text: &str) -> Option<(f64, usize)> {
    let trimmed = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let lead = text.len() - trimmed.len();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut has_digits = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        has_digits = true;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        let dot = i;
        i += 1;
        let mut frac = false;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            frac = true;
        }
        if has_digits || frac {
            has_digits = true;
        } else {
            i = dot;
        }
    }
    if !has_digits {
        return None;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let mut x = i + 1;
        if x < bytes.len() && matches!(bytes[x], b'+' | b'-') {
            x += 1;
        }
        let exp_start = x;
        while x < bytes.len() && bytes[x].is_ascii_digit() {
            x += 1;
        }
        if x > exp_start {
            i = x;
        }
    }
    let val = trimmed[..i].parse::<f64>().ok()?;
    Some((val, lead + i))
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-encode bytes outside `[A-Za-z0-9/-._~]` (`exr_uri_path`).
pub fn uri_path(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn decode_uri_inner(input: &str, allow_zip_nl: bool) -> Option<String> {
    if input.len() >= 2048 {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let mut c = bytes[i];
        if c == b'%' {
            if bytes.len() - i < 3 {
                return None;
            }
            let a = hex_digit(bytes[i + 1])?;
            let b = hex_digit(bytes[i + 2])?;
            c = a * 16 + b;
            i += 2;
            if allow_zip_nl && c == b'\n' {
                out.push(b'\n');
                i += 1;
                continue;
            }
        }
        if c < 32 || c == 127 {
            return None;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn resolve_path_inner(base: &str, href: &str, allow_zip_nl: bool) -> Option<String> {
    let href_part = href.split('#').next().unwrap_or("");
    if href_part.contains('?') {
        return None;
    }
    let decoded = decode_uri_inner(href_part, allow_zip_nl)?;
    if decoded.starts_with('/') || decoded.contains(':') || decoded.contains('\\') {
        return None;
    }
    let mut joined = String::new();
    if decoded.is_empty() {
        joined.push_str(base);
    } else if let Some(pos) = base.rfind('/') {
        joined.push_str(&base[..=pos]);
    }
    joined.push_str(&decoded);
    if joined.len() >= 2048 {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop()?;
            continue;
        }
        if parts.len() >= 256 {
            return None;
        }
        parts.push(seg);
    }
    let resolved = parts.join("/");
    if resolved.is_empty() || resolved.len() >= 2048 {
        return None;
    }
    Some(resolved)
}

/// Resolve a relative virtual archive/document path allowing `%0A` -> `\n` (`exr_epub_zip_path`).
///
/// Only succeeds when the resolved path contains `\n`; callers must verify an exact
/// case-sensitive member match in the archive.
pub fn resolve_path_zip_nl(base: &str, href: &str) -> Option<String> {
    let resolved = resolve_path_inner(base, href, true)?;
    resolved.contains('\n').then_some(resolved)
}

/// Validate a raw canonical relative archive/document path (`exr_canonical_path`).
pub fn canonical_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 2046 {
        return false;
    }
    if path
        .bytes()
        .any(|b| b < 32 || b == 127 || b == b':' || b == b'\\')
    {
        return false;
    }
    let mut depth = 0usize;
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        depth += 1;
        if depth > 256 {
            return false;
        }
    }
    true
}

/// Return `true` when `list` contains `word` as a whitespace-separated token (`exr_has_token`).
pub fn has_token(list: Option<&str>, word: &str) -> bool {
    let Some(list) = list else {
        return false;
    };
    list.split([' ', '\t', '\r', '\n', '\x0c', '\x0b'])
        .any(|tok| tok == word)
}

/// Compare two UTF-8 strings using Unicode uppercase mapping (`exr_link_case_equal`).
pub fn link_case_equal(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_uppercase)
        .eq(b.chars().flat_map(char::to_uppercase))
}

/// Validate that `text` contains only legal XML 1.0 characters (`exr_xml_text`).
pub fn is_valid_xml_text(text: &str) -> bool {
    text.chars().all(|ch| {
        let cp = ch as u32;
        matches!(cp, 0x09 | 0x0a | 0x0d | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x0001_0000..=0x0010_ffff)
    })
}

/// Escape text or attribute content for XML 1.0 serialization (`exr_xml_escape`).
pub fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#9;"),
            other => out.push(other),
        }
    }
    out
}

/// Decode a single Windows-1252 byte to its Unicode scalar (`exr_windows1252`).
pub fn windows1252(byte: u8) -> char {
    const MAP: [u16; 32] = [
        0x20ac, 0x0081, 0x201a, 0x0192, 0x201e, 0x2026, 0x2020, 0x2021, 0x02c6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x008d, 0x017d, 0x008f, 0x0090, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022,
        0x2013, 0x2014, 0x02dc, 0x2122, 0x0161, 0x203a, 0x0153, 0x009d, 0x017e, 0x0178,
    ];
    if (128..160).contains(&byte) {
        char::from_u32(u32::from(MAP[(byte - 128) as usize])).unwrap_or('\u{fffd}')
    } else {
        char::from(byte)
    }
}

/// Format an integer list counter using OOXML/RTF numbering format names (`exr_number_text`).
pub fn format_number_text(value: i32, format: &str) -> Result<String> {
    match format {
        "none" => Ok(String::new()),
        "bullet" => Ok("\u{2022}".to_owned()),
        "decimal" | "decimalFullWidth" => Ok(value.to_string()),
        "decimalZero" => Ok(format!("{value:02}")),
        "ordinal" => {
            let m = value.rem_euclid(100);
            let suffix = if (11..=13).contains(&m) {
                "th"
            } else {
                match value.rem_euclid(10) {
                    1 => "st",
                    2 => "nd",
                    3 => "rd",
                    _ => "th",
                }
            };
            Ok(format!("{value}{suffix}"))
        }
        "chineseCounting"
        | "chineseCountingThousand"
        | "taiwaneseCounting"
        | "japaneseCounting"
        | "chineseLegalSimplified"
        | "ideographLegalTraditional" => {
            const STD: [&str; 11] = [
                "〇", "一", "二", "三", "四", "五", "六", "七", "八", "九", "十",
            ];
            const LGL: [&str; 11] = [
                "零", "壹", "贰", "叁", "肆", "伍", "陆", "柒", "捌", "玖", "拾",
            ];
            let legal = matches!(
                format,
                "chineseLegalSimplified" | "ideographLegalTraditional"
            );
            let digits = if legal { &LGL } else { &STD };
            if (1..=9).contains(&value) {
                Ok(digits[value as usize].to_owned())
            } else if (10..=99).contains(&value) {
                let mut out = String::new();
                if value >= 20 || legal {
                    out.push_str(digits[(value / 10) as usize]);
                }
                out.push_str(digits[10]);
                if value % 10 != 0 {
                    out.push_str(digits[(value % 10) as usize]);
                }
                Ok(out)
            } else {
                Ok(value.to_string())
            }
        }
        "ideographTraditional" | "ideographZodiac" => {
            const STEMS: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
            const BRANCH: [&str; 12] = [
                "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
            ];
            let tbl: &[&str] = if format == "ideographZodiac" {
                &BRANCH
            } else {
                &STEMS
            };
            if value >= 1 && (value as usize) <= tbl.len() {
                Ok(tbl[(value - 1) as usize].to_owned())
            } else {
                Ok(value.to_string())
            }
        }
        "decimalEnclosedCircle"
        | "decimalEnclosedCircleChinese"
        | "ideographEnclosedCircle"
        | "decimalEnclosedParen"
        | "decimalEnclosedFullstop" => {
            let circled = matches!(
                format,
                "decimalEnclosedCircle"
                    | "decimalEnclosedCircleChinese"
                    | "ideographEnclosedCircle"
            );
            if circled && (1..=20).contains(&value) {
                Ok(char::from_u32(0x2460 + (value as u32 - 1))
                    .unwrap_or('?')
                    .to_string())
            } else {
                Ok(value.to_string())
            }
        }
        "lowerLetter" | "upperLetter" => {
            if value <= 0 {
                return Ok(value.to_string());
            }
            let base = if format == "upperLetter" { b'A' } else { b'a' };
            let mut n = value;
            let mut buf = Vec::new();
            while n > 0 {
                buf.push(base + ((n - 1) % 26) as u8);
                n = (n - 1) / 26;
            }
            buf.reverse();
            Ok(String::from_utf8(buf).unwrap_or_default())
        }
        "lowerRoman" | "upperRoman" => {
            const TABLE: [(i32, &str); 13] = [
                (1000, "M"),
                (900, "CM"),
                (500, "D"),
                (400, "CD"),
                (100, "C"),
                (90, "XC"),
                (50, "L"),
                (40, "XL"),
                (10, "X"),
                (9, "IX"),
                (5, "V"),
                (4, "IV"),
                (1, "I"),
            ];
            if value <= 0 || value > 3999 {
                return Ok(value.to_string());
            }
            let lower = format == "lowerRoman";
            let mut n = value;
            let mut out = String::new();
            for &(num, sym) in &TABLE {
                while n >= num {
                    n -= num;
                    if lower {
                        out.push_str(&sym.to_ascii_lowercase());
                    } else {
                        out.push_str(sym);
                    }
                }
            }
            Ok(out)
        }
        _ => Err(Error::format(format!(
            "Unsupported numbering format: {format}"
        ))),
    }
}
