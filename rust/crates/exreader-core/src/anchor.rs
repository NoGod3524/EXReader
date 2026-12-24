// SPDX-License-Identifier: MIT

//! Portable reflow text quote anchors (`exr_anchor`) and compact W3C Web Annotation
//! JSON export/import mirroring `src/anchor.c` and `src/annotation.c`.

use std::fmt::Write as _;

use crate::document::Document;
use crate::error::{Control, Error, Limits, Result, check_cancelled};
use crate::fixed::{AnchorMatch, AnchorState};
use crate::text::{KmpMatcher, is_utf8_boundary};

const ANNO_CONTEXT: &str = "http://www.w3.org/ns/anno.jsonld";
const ANNO_JSON_LIMIT: usize = 1024 * 1024;

/// Portable quote-and-context anchor for normalized reflow document text (`exr_anchor`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Anchor {
    /// Original start UTF-8 byte offset (`None` when imported from offset-less JSON).
    pub start: Option<usize>,
    /// Original exclusive end UTF-8 byte offset.
    pub end: Option<usize>,
    /// Selected UTF-8 quote (`None` denotes a legacy offset-only anchor).
    pub exact: Option<String>,
    /// Up to 32 Unicode scalars preceding the selection.
    pub prefix: Option<String>,
    /// Up to 32 Unicode scalars following the selection.
    pub suffix: Option<String>,
    /// Optional chapter virtual path scope.
    pub chapter: Option<String>,
}

impl Anchor {
    /// Capture an anchor from `[start, end)` in `doc.text()` (`exr_anchor_create`).
    pub fn create(doc: &Document, start: usize, end: usize) -> Result<Self> {
        let text = doc.text();
        let bytes = text.as_bytes();
        if start > end || !is_utf8_boundary(bytes, start) || !is_utf8_boundary(bytes, end) {
            return Err(Error::argument(
                "Selection must lie on UTF-8 boundaries inside the document",
            ));
        }
        if end - start > Limits::ANCHOR_QUOTE_LIMIT {
            return Err(Error::limit("Anchor quote exceeds 64 KiB"));
        }
        let mut lo = 0usize;
        let mut hi = text.len();
        let mut chapter = None;
        for ch in doc.chapters() {
            let root = &doc.nodes()[ch.root];
            if let (Some(begin), Some(finish)) = (root.start, root.end)
                && begin <= finish
                && finish <= text.len()
                && start >= begin
                && end <= finish
                && (start < finish || (start == end && finish == text.len()))
                && !ch.path.is_empty()
            {
                lo = begin;
                hi = finish;
                chapter = Some(ch.path.clone());
                break;
            }
        }
        let left = step_back_scalars(&text[lo..start], Limits::ANCHOR_CONTEXT_SCALARS) + lo;
        let right = start_plus_scalars(&text[end..hi], Limits::ANCHOR_CONTEXT_SCALARS) + end;
        Ok(Self {
            start: Some(start),
            end: Some(end),
            exact: Some(text[start..end].to_owned()),
            prefix: Some(text[left..start].to_owned()),
            suffix: Some(text[end..right].to_owned()),
            chapter,
        })
    }

    /// Validate anchor lengths, UTF-8, and offset consistency (`exr_anchor_validate`).
    pub fn validate(&self) -> Result<()> {
        match (self.start, self.end) {
            (Some(s), Some(e)) if s > e => return Err(Error::argument("Invalid anchor range")),
            (Some(_), None) | (None, Some(_)) => {
                return Err(Error::argument("Invalid anchor range"));
            }
            _ => {}
        }
        if let Some(exact) = &self.exact {
            if exact.len() > Limits::ANCHOR_QUOTE_LIMIT {
                return Err(Error::limit("Anchor selector exceeds its size limit"));
            }
            if let (Some(s), Some(e)) = (self.start, self.end)
                && e - s != exact.len()
            {
                return Err(Error::argument("Anchor range and quote length disagree"));
            }
        }
        validate_context(self.prefix.as_deref())?;
        validate_context(self.suffix.as_deref())?;
        if let Some(ch) = &self.chapter
            && ch.len() > 2046
        {
            return Err(Error::limit("Anchor chapter path exceeds 2046 bytes"));
        }
        Ok(())
    }

    /// Resolve this anchor read-only inside `doc` without falling back to stale offsets.
    pub fn resolve(&self, doc: &Document, control: Option<&Control<'_>>) -> Result<AnchorMatch> {
        self.validate()?;
        check_cancelled(control)?;
        let Some(exact) = self.exact.as_deref() else {
            return Ok(AnchorMatch {
                state: AnchorState::Legacy,
                range: None,
            });
        };
        let prefix = self.prefix.as_deref().unwrap_or("");
        let suffix = self.suffix.as_deref().unwrap_or("");
        let mut search = AnchorSearch {
            text: doc.text().as_bytes(),
            exact: exact.as_bytes(),
            prefix: prefix.as_bytes(),
            suffix: suffix.as_bytes(),
            control,
            lo: 0,
            hi: doc.text().len(),
            best_score: 0,
            best_start: 0,
            tied: false,
        };
        if let Some(ch_path) = self.chapter.as_deref().filter(|s| !s.is_empty()) {
            for ch in doc.chapters() {
                if ch.path == ch_path {
                    let root = &doc.nodes()[ch.root];
                    if let (Some(lo), Some(hi)) = (root.start, root.end)
                        && lo <= hi
                        && hi <= search.text.len()
                    {
                        search.lo = lo;
                        search.hi = hi;
                        search.search_scope()?;
                    }
                }
            }
        } else {
            search.search_scope()?;
        }
        if search.best_score == 0 {
            Ok(AnchorMatch {
                state: AnchorState::Missing,
                range: None,
            })
        } else if search.tied {
            Ok(AnchorMatch {
                state: AnchorState::Ambiguous,
                range: None,
            })
        } else {
            Ok(AnchorMatch {
                state: AnchorState::Found,
                range: Some((search.best_start, search.best_start + exact.len())),
            })
        }
    }
}

struct AnchorSearch<'a> {
    text: &'a [u8],
    exact: &'a [u8],
    prefix: &'a [u8],
    suffix: &'a [u8],
    control: Option<&'a Control<'a>>,
    lo: usize,
    hi: usize,
    best_score: u32,
    best_start: usize,
    tied: bool,
}

impl AnchorSearch<'_> {
    fn candidate(&mut self, at: usize) {
        if at < self.lo || at > self.hi || self.exact.len() > self.hi - at {
            return;
        }
        let end = at + self.exact.len();
        if !is_utf8_boundary(self.text, at) || !is_utf8_boundary(self.text, end) {
            return;
        }
        let mut score = 0u32;
        if if self.prefix.is_empty() {
            at == self.lo
        } else {
            self.prefix.len() <= at - self.lo
                && &self.text[at - self.prefix.len()..at] == self.prefix
        } {
            score += 1;
        }
        if if self.suffix.is_empty() {
            end == self.hi
        } else {
            self.suffix.len() <= self.hi - end
                && &self.text[end..end + self.suffix.len()] == self.suffix
        } {
            score += 1;
        }
        if score == 0 {
            return;
        }
        if score > self.best_score {
            self.best_score = score;
            self.best_start = at;
            self.tied = false;
        } else if score == self.best_score && at != self.best_start {
            self.tied = true;
        }
    }

    fn search_pattern(&mut self, pattern: &[u8], after: bool) -> Result<()> {
        if self.best_score == 2 && self.tied {
            return Ok(());
        }
        if pattern.is_empty() || pattern.len() > self.hi - self.lo {
            return Ok(());
        }
        let matcher = KmpMatcher::new(pattern, self.control)?;
        let scope = &self.text[self.lo..self.hi];
        let mut state = 0usize;
        let mut cursor = 0usize;
        while let Some(end) = matcher.scan_from(scope, cursor, &mut state, self.control)? {
            let at = self.lo + if after { end } else { end - pattern.len() };
            self.candidate(at);
            if self.best_score == 2 && self.tied {
                return Ok(());
            }
            if state > 0 {
                state = matcher.prefix[state - 1] as usize;
            }
            cursor = end;
        }
        Ok(())
    }

    fn search_scope(&mut self) -> Result<()> {
        if !self.exact.is_empty() {
            return self.search_pattern(self.exact, false);
        }
        if self.prefix.is_empty() != self.suffix.is_empty() {
            let edge = if self.prefix.is_empty() {
                self.lo
            } else {
                self.hi
            };
            self.candidate(edge);
            if self.best_score == 2 {
                return check_cancelled(self.control);
            }
        }
        if !self.prefix.is_empty() {
            self.search_pattern(self.prefix, true)?;
        }
        if !self.suffix.is_empty() {
            self.search_pattern(self.suffix, false)?;
        }
        if self.prefix.is_empty() && !self.suffix.is_empty() {
            self.candidate(self.lo);
        }
        if self.suffix.is_empty() && !self.prefix.is_empty() {
            self.candidate(self.hi);
        }
        if self.prefix.is_empty() && self.suffix.is_empty() && self.lo == self.hi {
            self.candidate(self.lo);
        }
        Ok(())
    }
}

fn validate_context(value: Option<&str>) -> Result<()> {
    let Some(s) = value else {
        return Ok(());
    };
    if s.len() > Limits::ANCHOR_CONTEXT_BYTES {
        return Err(Error::limit("Anchor selector exceeds its size limit"));
    }
    if s.chars().count() > Limits::ANCHOR_CONTEXT_SCALARS {
        return Err(Error::limit("Anchor context exceeds 32 Unicode scalars"));
    }
    Ok(())
}

fn step_back_scalars(slice: &str, max_scalars: usize) -> usize {
    let mut pos = slice.len();
    for _ in 0..max_scalars {
        if let Some((idx, _)) = slice[..pos].char_indices().next_back() {
            pos = idx;
        } else {
            break;
        }
    }
    pos
}

fn start_plus_scalars(slice: &str, max_scalars: usize) -> usize {
    let mut pos = 0usize;
    for (i, (idx, ch)) in slice.char_indices().enumerate() {
        if i >= max_scalars {
            break;
        }
        pos = idx + ch.len_utf8();
    }
    pos
}

/// Compact W3C Web Annotation JSON profile (`exr_text_annotation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextAnnotation {
    /// Optional annotation identifier.
    pub id: Option<String>,
    /// Required target resource identifier.
    pub source: String,
    /// Plain-text body value.
    pub text: String,
    /// Quote selector anchor (offsets are cleared on import).
    pub anchor: Anchor,
}

impl TextAnnotation {
    /// Serialize to compact W3C Web Annotation JSON (`exr_text_annotation_export`).
    pub fn export_json(&self) -> Result<String> {
        let Some(exact) = self.anchor.exact.as_deref() else {
            return Err(Error::argument("Invalid text annotation or UTF-8 metadata"));
        };
        if self.source.is_empty()
            || self.source.len() > 4096
            || self.id.as_deref().is_some_and(|s| s.len() > 4096)
            || self.text.len() > ANNO_JSON_LIMIT
            || self.source.contains('\0')
            || self.text.contains('\0')
            || self.id.as_deref().is_some_and(|s| s.contains('\0'))
        {
            return Err(Error::argument("Invalid text annotation or UTF-8 metadata"));
        }
        self.anchor.validate()?;
        let mut out = String::from("{\"@context\":\"");
        out.push_str(ANNO_CONTEXT);
        out.push_str("\",\"type\":\"Annotation\"");
        if let Some(id) = &self.id {
            out.push_str(",\"id\":");
            push_json_string(&mut out, id);
        }
        out.push_str(",\"body\":{\"type\":\"TextualBody\",\"format\":\"text/plain\",\"value\":");
        push_json_string(&mut out, &self.text);
        out.push_str("},\"target\":{\"type\":\"SpecificResource\",\"source\":");
        push_json_string(&mut out, &self.source);
        out.push_str(",\"selector\":{\"type\":\"TextQuoteSelector\",\"exact\":");
        push_json_string(&mut out, exact);
        if let Some(prefix) = &self.anchor.prefix {
            out.push_str(",\"prefix\":");
            push_json_string(&mut out, prefix);
        }
        if let Some(suffix) = &self.anchor.suffix {
            out.push_str(",\"suffix\":");
            push_json_string(&mut out, suffix);
        }
        out.push_str("}}}");
        if out.len() > ANNO_JSON_LIMIT {
            return Err(Error::limit("Annotation JSON exceeds 1 MiB"));
        }
        Ok(out)
    }

    /// Parse compact W3C Web Annotation JSON (`exr_text_annotation_import`).
    pub fn import_json(json: &[u8]) -> Result<Self> {
        if json.is_empty() {
            return Err(Error::argument("Missing annotation JSON"));
        }
        if json.len() > ANNO_JSON_LIMIT {
            return Err(Error::limit("Annotation JSON exceeds 1 MiB"));
        }
        if json.contains(&0) {
            return Err(Error::format(
                "Invalid or unsupported text annotation JSON profile",
            ));
        }
        let mut reader = JsonReader { data: json, at: 0 };
        let mut parsed = ParsedAnno::default();
        reader.parse_object(0, &mut parsed)?;
        reader.skip_ws();
        if reader.at != json.len() {
            return Err(Error::format(
                "Invalid or unsupported text annotation JSON profile",
            ));
        }
        let source = parsed
            .source
            .ok_or_else(|| Error::format("Missing annotation source"))?;
        let text = parsed
            .text
            .ok_or_else(|| Error::format("Missing annotation body text"))?;
        let exact = parsed
            .exact
            .ok_or_else(|| Error::format("Missing TextQuoteSelector exact"))?;
        if source.is_empty()
            || source.len() > 4096
            || parsed.id.as_deref().is_some_and(|s| s.len() > 4096)
        {
            return Err(Error::format(
                "Invalid or unsupported text annotation JSON profile",
            ));
        }
        let anchor = Anchor {
            start: None,
            end: None,
            exact: Some(exact),
            prefix: parsed.prefix,
            suffix: parsed.suffix,
            chapter: None,
        };
        anchor.validate()?;
        Ok(Self {
            id: parsed.id,
            source,
            text,
            anchor,
        })
    }
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 32 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[derive(Default)]
struct ParsedAnno {
    id: Option<String>,
    source: Option<String>,
    text: Option<String>,
    exact: Option<String>,
    prefix: Option<String>,
    suffix: Option<String>,
}

struct JsonReader<'a> {
    data: &'a [u8],
    at: usize,
}

impl JsonReader<'_> {
    fn err() -> Error {
        Error::format("Invalid or unsupported text annotation JSON profile")
    }

    fn skip_ws(&mut self) {
        while self.at < self.data.len()
            && matches!(self.data[self.at], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.at += 1;
        }
    }

    fn take(&mut self, expected: u8) -> bool {
        self.skip_ws();
        if self.at < self.data.len() && self.data[self.at] == expected {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn hex4(&mut self) -> Result<u32> {
        let mut val = 0u32;
        for _ in 0..4 {
            let b = *self.data.get(self.at).ok_or_else(Self::err)?;
            self.at += 1;
            let d = match b {
                b'0'..=b'9' => u32::from(b - b'0'),
                b'a'..=b'f' => u32::from(b - b'a' + 10),
                b'A'..=b'F' => u32::from(b - b'A' + 10),
                _ => return Err(Self::err()),
            };
            val = val * 16 + d;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String> {
        if !self.take(b'"') {
            return Err(Self::err());
        }
        let mut out = Vec::new();
        while self.at < self.data.len() {
            let b = self.data[self.at];
            self.at += 1;
            if b == b'"' {
                let s = String::from_utf8(out).map_err(|_| Self::err())?;
                if s.len() > ANNO_JSON_LIMIT {
                    return Err(Error::limit("Annotation string exceeds 1 MiB"));
                }
                return Ok(s);
            }
            if b < 32 {
                return Err(Self::err());
            }
            if b == b'\\' {
                let esc = *self.data.get(self.at).ok_or_else(Self::err)?;
                self.at += 1;
                match esc {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'u' => {
                        let mut cp = self.hex4()?;
                        if (0xd800..=0xdbff).contains(&cp) {
                            if self.data.len().saturating_sub(self.at) < 2
                                || self.data[self.at] != b'\\'
                                || self.data[self.at + 1] != b'u'
                            {
                                return Err(Self::err());
                            }
                            self.at += 2;
                            let low = self.hex4()?;
                            if !(0xdc00..=0xdfff).contains(&low) {
                                return Err(Self::err());
                            }
                            cp = 0x10000 + ((cp - 0xd800) << 10) + (low - 0xdc00);
                        }
                        if cp == 0 || (0xdc00..=0xdfff).contains(&cp) {
                            return Err(Self::err());
                        }
                        let ch = char::from_u32(cp).ok_or_else(Self::err)?;
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                    _ => return Err(Self::err()),
                }
            } else {
                out.push(b);
            }
            if out.len() > ANNO_JSON_LIMIT {
                return Err(Error::limit("Annotation string exceeds 1 MiB"));
            }
        }
        Err(Self::err())
    }

    fn skip_value(&mut self, depth: usize) -> Result<()> {
        self.skip_ws();
        if depth > 32 || self.at >= self.data.len() {
            return Err(Self::err());
        }
        match self.data[self.at] {
            b'"' => {
                let _ = self.parse_string()?;
                Ok(())
            }
            b'{' | b'[' => {
                let is_obj = self.data[self.at] == b'{';
                let close = if is_obj { b'}' } else { b']' };
                self.at += 1;
                if self.take(close) {
                    return Ok(());
                }
                loop {
                    if is_obj {
                        let _ = self.parse_string()?;
                        if !self.take(b':') {
                            return Err(Self::err());
                        }
                    }
                    self.skip_value(depth + 1)?;
                    if self.take(close) {
                        return Ok(());
                    }
                    if !self.take(b',') {
                        return Err(Self::err());
                    }
                }
            }
            b't' | b'f' | b'n' => {
                let word: &[u8] = match self.data[self.at] {
                    b't' => b"true",
                    b'f' => b"false",
                    _ => b"null",
                };
                if !self.data[self.at..].starts_with(word) {
                    return Err(Self::err());
                }
                self.at += word.len();
                Ok(())
            }
            _ => {
                if self.data[self.at] == b'-' {
                    self.at += 1;
                }
                let first = *self.data.get(self.at).ok_or_else(Self::err)?;
                self.at += 1;
                if first != b'0' {
                    if !first.is_ascii_digit() {
                        return Err(Self::err());
                    }
                    while self.at < self.data.len() && self.data[self.at].is_ascii_digit() {
                        self.at += 1;
                    }
                }
                if self.at < self.data.len() && self.data[self.at] == b'.' {
                    self.at += 1;
                    let start = self.at;
                    while self.at < self.data.len() && self.data[self.at].is_ascii_digit() {
                        self.at += 1;
                    }
                    if self.at == start {
                        return Err(Self::err());
                    }
                }
                if self.at < self.data.len() && matches!(self.data[self.at], b'e' | b'E') {
                    self.at += 1;
                    if self.at < self.data.len() && matches!(self.data[self.at], b'+' | b'-') {
                        self.at += 1;
                    }
                    let start = self.at;
                    while self.at < self.data.len() && self.data[self.at].is_ascii_digit() {
                        self.at += 1;
                    }
                    if self.at == start {
                        return Err(Self::err());
                    }
                }
                Ok(())
            }
        }
    }

    fn parse_object(&mut self, kind: u32, out: &mut ParsedAnno) -> Result<()> {
        let keys: &[&str] = match kind {
            0 => &["@context", "type", "id", "body", "target"],
            1 => &["type", "format", "value"],
            2 => &["type", "source", "selector"],
            _ => &["type", "exact", "prefix", "suffix"],
        };
        let required: u32 = match kind {
            0 => 27,
            1 => 5,
            2 => 6,
            _ => 3,
        };
        let mut seen = 0u32;
        if !self.take(b'{') || self.take(b'}') {
            return Err(Self::err());
        }
        loop {
            let key = self.parse_string()?;
            if (key.starts_with('@') && !(kind == 0 && key == "@context"))
                || (kind == 2 && (key == "scope" || key == "state"))
                || (kind == 3 && key == "refinedBy")
            {
                return Err(Self::err());
            }
            if !self.take(b':') {
                return Err(Self::err());
            }
            if let Some(k) = keys.iter().position(|&item| item == key) {
                let bit = 1u32 << k;
                if seen & bit != 0 {
                    return Err(Self::err());
                }
                seen |= bit;
                if kind == 0 && (k == 3 || k == 4) {
                    self.parse_object(if k == 3 { 1 } else { 2 }, out)?;
                } else if kind == 2 && k == 2 {
                    self.parse_object(3, out)?;
                } else {
                    let val = self.parse_string()?;
                    match (kind, k) {
                        (0, 0) if val != ANNO_CONTEXT => return Err(Self::err()),
                        (0, 1) if val != "Annotation" => return Err(Self::err()),
                        (0, 2) => out.id = Some(val),
                        (1, 0) if val != "TextualBody" => return Err(Self::err()),
                        (1, 1) if val != "text/plain" => return Err(Self::err()),
                        (1, 2) => out.text = Some(val),
                        (2, 0) if val != "SpecificResource" => return Err(Self::err()),
                        (2, 1) => out.source = Some(val),
                        (3, 0) if val != "TextQuoteSelector" => return Err(Self::err()),
                        (3, 1) => out.exact = Some(val),
                        (3, 2) => out.prefix = Some(val),
                        (3, 3) => out.suffix = Some(val),
                        _ => {}
                    }
                }
            } else {
                self.skip_value(1)?;
            }
            if self.take(b'}') {
                return if (seen & required) == required {
                    Ok(())
                } else {
                    Err(Self::err())
                };
            }
            if !self.take(b',') {
                return Err(Self::err());
            }
        }
    }
}
