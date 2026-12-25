// SPDX-License-Identifier: MIT

//! W3C EPUB CFI 1.1 syntax parser, serializer, endpoint expander, DOM mapping,
//! quoted text assertions, spine routing, and range APIs mirroring `src/cfi*.c`.

use crate::document::{Document, NodeKind, XML_NS, is_projection_space, local_name};
use crate::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use crate::text::{find_bytes_kmp, is_utf8_boundary};

const CFI_MAX: usize = 65_536;
const CFI_MAX_STEPS: usize = 768;

/// Diagnostic error code matching `exr_cfi_error_code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum CfiErrorCode {
    /// Valid CFI.
    Valid = 0,
    /// Structural syntax error.
    Syntax = 1,
    /// Invalid numeric step, offset, or decimal precision.
    Number = 2,
    /// Invalid `^` escape sequence.
    Escape = 3,
    /// Invalid bracketed assertion or parameter.
    Assertion = 4,
    /// Invalid range structure or side bias.
    Range = 5,
    /// Invalid UTF-8, control character, or non-character.
    Encoding = 6,
    /// CFI exceeds size or step limit.
    Limit = 7,
}

/// Syntax diagnostic reported by [`Cfi::parse`] (`exr_cfi_diagnostic`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CfiDiagnostic {
    /// Specific diagnostic code.
    pub code: CfiErrorCode,
    /// UTF-8 byte index in the input string.
    pub byte: usize,
}

/// Immutable parsed EPUB CFI 1.1 representation (`exr_cfi`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cfi {
    data: String,
    range: bool,
    comma: [usize; 2],
}

impl Cfi {
    /// Parse a wrapped `epubcfi(...)` or bare CFI scheme data string.
    pub fn parse(text: &str) -> std::result::Result<Self, (CfiDiagnostic, Error)> {
        if text.len() > CFI_MAX {
            let diag = CfiDiagnostic {
                code: CfiErrorCode::Limit,
                byte: CFI_MAX,
            };
            return Err((diag, diag_error(diag)));
        }
        for (idx, ch) in text.char_indices() {
            let cp = ch as u32;
            if (cp < 32 && !matches!(cp, 9 | 10 | 13)) || matches!(cp, 0xfffe | 0xffff) {
                let diag = CfiDiagnostic {
                    code: CfiErrorCode::Encoding,
                    byte: idx,
                };
                return Err((diag, diag_error(diag)));
            }
        }
        let bytes = text.as_bytes();
        let (begin, end) = if let Some(_rest) = text.strip_prefix("epubcfi(") {
            if text.len() < 10 || !text.ends_with(')') {
                let diag = CfiDiagnostic {
                    code: CfiErrorCode::Syntax,
                    byte: text.len(),
                };
                return Err((diag, diag_error(diag)));
            }
            (8, text.len() - 1)
        } else {
            (0, text.len())
        };
        let mut lexer = Lexer {
            s: bytes,
            at: begin,
            end,
            steps: 0,
            diag: None,
            side: false,
            offset: false,
        };
        if !lexer.path(true) {
            let diag = lexer.diag.unwrap_or(CfiDiagnostic {
                code: CfiErrorCode::Syntax,
                byte: lexer.at,
            });
            return Err((diag, diag_error(diag)));
        }
        let mut range = false;
        let mut comma = [0usize; 2];
        if lexer.peek() == Some(b',') {
            let side = lexer.side;
            if lexer.offset {
                let diag = CfiDiagnostic {
                    code: CfiErrorCode::Range,
                    byte: lexer.at,
                };
                return Err((diag, diag_error(diag)));
            }
            range = true;
            comma[0] = lexer.at - begin;
            lexer.at += 1;
            if !lexer.path(false) {
                let diag = lexer.diag.unwrap_or(CfiDiagnostic {
                    code: CfiErrorCode::Syntax,
                    byte: lexer.at,
                });
                return Err((diag, diag_error(diag)));
            }
            let side = side | lexer.side;
            if lexer.peek() != Some(b',') {
                let diag = CfiDiagnostic {
                    code: CfiErrorCode::Range,
                    byte: lexer.at,
                };
                return Err((diag, diag_error(diag)));
            }
            comma[1] = lexer.at - begin;
            lexer.at += 1;
            if !lexer.path(false) {
                let diag = lexer.diag.unwrap_or(CfiDiagnostic {
                    code: CfiErrorCode::Syntax,
                    byte: lexer.at,
                });
                return Err((diag, diag_error(diag)));
            }
            if side || lexer.side {
                let diag = CfiDiagnostic {
                    code: CfiErrorCode::Range,
                    byte: lexer.at,
                };
                return Err((diag, diag_error(diag)));
            }
        }
        if lexer.at != lexer.end {
            let diag = CfiDiagnostic {
                code: CfiErrorCode::Syntax,
                byte: lexer.at,
            };
            return Err((diag, diag_error(diag)));
        }
        if end - begin > CFI_MAX - 9 {
            let diag = CfiDiagnostic {
                code: CfiErrorCode::Limit,
                byte: lexer.at,
            };
            return Err((diag, diag_error(diag)));
        }
        Ok(Self {
            data: text[begin..end].to_owned(),
            range,
            comma,
        })
    }

    /// Serialize wrapped in `epubcfi(...)`, preserving assertion and parameter order.
    pub fn serialize(&self) -> String {
        format!("epubcfi({})", self.data)
    }

    /// Whether this CFI denotes a range (`P,S,E`).
    pub fn is_range(&self) -> bool {
        self.range
    }

    /// Expand a range `P,S,E` into wrapped `(PS, PE)`. A point yields two identical strings.
    pub fn endpoints(&self) -> (String, String) {
        if !self.range {
            let s = self.serialize();
            return (s.clone(), s);
        }
        let base = &self.data[..self.comma[0]];
        let s = &self.data[self.comma[0] + 1..self.comma[1]];
        let e = &self.data[self.comma[1] + 1..];
        (format!("epubcfi({base}{s})"), format!("epubcfi({base}{e})"))
    }
}

fn diag_error(diag: CfiDiagnostic) -> Error {
    let msg = format!("CFI error {} at byte {}", diag.code as u32, diag.byte);
    match diag.code {
        CfiErrorCode::Encoding => Error::encoding(msg),
        CfiErrorCode::Limit => Error::limit(msg),
        _ => Error::format(msg),
    }
}

struct Lexer<'a> {
    s: &'a [u8],
    at: usize,
    end: usize,
    steps: usize,
    diag: Option<CfiDiagnostic>,
    side: bool,
    offset: bool,
}

impl Lexer<'_> {
    fn reject(&mut self, code: CfiErrorCode) -> bool {
        if self.diag.is_none() {
            self.diag = Some(CfiDiagnostic {
                code,
                byte: self.at,
            });
        }
        false
    }

    fn peek(&self) -> Option<u8> {
        (self.at < self.end).then(|| self.s[self.at])
    }

    fn number(&mut self, decimal: u8) -> bool {
        let begin = self.at;
        let mut value = 0usize;
        if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
            return self.reject(CfiErrorCode::Number);
        }
        while let Some(b) = self.peek().filter(u8::is_ascii_digit) {
            let d = usize::from(b - b'0');
            match value.checked_mul(10).and_then(|v| v.checked_add(d)) {
                Some(v) => value = v,
                None => return self.reject(CfiErrorCode::Number),
            }
            self.at += 1;
        }
        if self.at - begin > 1 && self.s[begin] == b'0' {
            return self.reject(CfiErrorCode::Number);
        }
        let mut fraction = false;
        if decimal > 0 && self.peek() == Some(b'.') {
            fraction = true;
            self.at += 1;
            let fbegin = self.at;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.at += 1;
            }
            if fbegin == self.at || self.s[self.at - 1] == b'0' {
                return self.reject(CfiErrorCode::Number);
            }
        }
        if decimal == 2 && (value > 100 || (value == 100 && fraction)) {
            return self.reject(CfiErrorCode::Number);
        }
        true
    }

    fn value(&mut self, key: bool) -> bool {
        let begin = self.at;
        while let Some(c) = self.peek() {
            if matches!(c, b']' | b',' | b';' | b'=') {
                break;
            }
            if c == b'^' {
                self.at += 1;
                let Some(next) = self.peek() else {
                    return self.reject(CfiErrorCode::Escape);
                };
                if !matches!(next, b'^' | b'[' | b']' | b'(' | b')' | b',' | b';' | b'=') {
                    return self.reject(CfiErrorCode::Escape);
                }
            } else if matches!(c, b'[' | b'(' | b')') || (key && c == b' ') {
                return self.reject(CfiErrorCode::Assertion);
            }
            self.at += 1;
        }
        if self.at > begin {
            true
        } else {
            self.reject(CfiErrorCode::Assertion)
        }
    }

    fn assertion(&mut self, text: bool) -> bool {
        if self.peek() != Some(b'[') {
            return true;
        }
        let mut has = false;
        let mut seen_side = false;
        self.at += 1;
        if !matches!(self.peek(), Some(b';' | b',')) {
            if !self.value(false) {
                return false;
            }
            has = true;
        }
        if self.peek() == Some(b',') {
            if !text {
                return self.reject(CfiErrorCode::Assertion);
            }
            self.at += 1;
            if !self.value(false) {
                return false;
            }
            has = true;
        }
        while self.peek() == Some(b';') {
            self.at += 1;
            let key_start = self.at;
            if !self.value(true) {
                return false;
            }
            let key_end = self.at;
            if self.peek() != Some(b'=') {
                return self.reject(CfiErrorCode::Assertion);
            }
            self.at += 1;
            let val_start = self.at;
            if !self.value(false) {
                return false;
            }
            if &self.s[key_start..key_end] == b"s" {
                let val = &self.s[val_start..self.at];
                if seen_side || (val != b"a" && val != b"b") {
                    return self.reject(CfiErrorCode::Assertion);
                }
                seen_side = true;
                self.side = true;
            } else {
                while self.peek() == Some(b',') {
                    self.at += 1;
                    if !self.value(false) {
                        return false;
                    }
                }
            }
            has = true;
        }
        if !has || self.peek() != Some(b']') {
            return self.reject(CfiErrorCode::Assertion);
        }
        self.at += 1;
        true
    }

    fn path(&mut self, required: bool) -> bool {
        let begin = self.at;
        let mut need_step = required;
        let mut terminal = false;
        self.offset = false;
        self.side = false;
        loop {
            match self.peek() {
                Some(b'/') => {
                    if terminal || self.side {
                        return self.reject(CfiErrorCode::Syntax);
                    }
                    self.steps += 1;
                    if self.steps > CFI_MAX_STEPS {
                        return self.reject(CfiErrorCode::Limit);
                    }
                    self.at += 1;
                    if !self.number(0) || !self.assertion(false) {
                        return false;
                    }
                    need_step = false;
                }
                Some(b'!') => {
                    if terminal || self.side || need_step || (required && self.at == begin) {
                        return self.reject(CfiErrorCode::Syntax);
                    }
                    self.at += 1;
                    if !matches!(self.peek(), Some(b'/' | b':' | b'@' | b'~')) {
                        return self.reject(CfiErrorCode::Syntax);
                    }
                }
                Some(c @ (b':' | b'~' | b'@')) => {
                    if terminal || self.side || need_step {
                        return self.reject(CfiErrorCode::Syntax);
                    }
                    let mut spatial = false;
                    self.at += 1;
                    let dec = if c == b'@' { 2 } else { u8::from(c != b':') };
                    if !self.number(dec) {
                        return false;
                    }
                    if c == b'@' {
                        spatial = true;
                        if self.peek() != Some(b':') {
                            return self.reject(CfiErrorCode::Syntax);
                        }
                        self.at += 1;
                        if !self.number(2) {
                            return false;
                        }
                    } else if c == b'~' && self.peek() == Some(b'@') {
                        spatial = true;
                        self.at += 1;
                        if !self.number(2) {
                            return false;
                        }
                        if self.peek() != Some(b':') {
                            return self.reject(CfiErrorCode::Syntax);
                        }
                        self.at += 1;
                        if !self.number(2) {
                            return false;
                        }
                    }
                    if !self.assertion(c == b':') {
                        return false;
                    }
                    if spatial && self.side {
                        return self.reject(CfiErrorCode::Assertion);
                    }
                    self.offset = true;
                    terminal = true;
                }
                _ => break,
            }
        }
        if need_step {
            return self.reject(CfiErrorCode::Syntax);
        }
        true
    }
}

/// Chapter-local DOM location for an EPUB CFI (`exr_cfi_point`).
///
/// For [`NodeKind::Text`] nodes, `offset` counts UTF-16 code units in raw,
/// uncollapsed node text. For element nodes, `offset == None` denotes the element
/// itself, and `Some(k)` denotes the `k`-th child boundary. `side`: `0` unspecified,
/// `1` before (`;s=b`), `2` after (`;s=a`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CfiPoint {
    /// Node index inside the owning document.
    pub node: usize,
    /// UTF-16 text unit offset (for text nodes) or child boundary (`None` = element itself).
    pub offset: Option<usize>,
    /// Side bias: `0` unspecified, `1` before, `2` after.
    pub side: u8,
}

/// Cross-chapter EPUB CFI simple range (`exr_cfi_range`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CfiRange {
    /// Start chapter index.
    pub start_chapter: usize,
    /// End chapter index.
    pub end_chapter: usize,
    /// Start DOM point (`side == 0`).
    pub start: CfiPoint,
    /// End DOM point (`side == 0`).
    pub end: CfiPoint,
}

fn node_id(doc: &Document, idx: usize) -> Option<&str> {
    let n = &doc.nodes[idx];
    let id = n.attribute("id").filter(|s| !s.is_empty());
    id.or_else(|| n.attribute(&format!("{XML_NS}id")))
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn escape_cfi_value(out: &mut String, s: &str) -> Result<()> {
    for ch in s.chars() {
        if matches!(ch, '^' | '[' | ']' | '(' | ')' | ',' | ';' | '=') {
            out.push('^');
        }
        out.push(ch);
        if out.len() > CFI_MAX {
            return Err(Error::limit("CFI path exceeds size limit"));
        }
    }
    Ok(())
}

fn push_step(out: &mut String, index: usize, id: Option<&str>, side: u8) -> Result<()> {
    use std::fmt::Write as _;
    let _ = write!(out, "/{index}");
    let id = id.filter(|s| !s.is_empty());
    if let Some(val) = id
        && val.len() > 4096
    {
        return Err(Error::limit("CFI ID assertion exceeds 4096 bytes"));
    }
    if id.is_some() || side != 0 {
        out.push('[');
        if let Some(val) = id {
            escape_cfi_value(out, val)?;
        }
        if side != 0 {
            out.push_str(if side == 1 { ";s=b" } else { ";s=a" });
        }
        out.push(']');
    }
    if out.len() > CFI_MAX {
        return Err(Error::limit("CFI path exceeds size limit"));
    }
    Ok(())
}

fn parse_step_int(input: &str) -> Option<(usize, &str)> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return None;
    }
    if bytes[0] == b'0' && bytes.len() > 1 && bytes[1].is_ascii_digit() {
        return None;
    }
    let mut i = 0usize;
    let mut n = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        let d = usize::from(bytes[i] - b'0');
        n = n.checked_mul(10)?.checked_add(d)?;
        i += 1;
    }
    Some((n, &input[i..]))
}

fn parse_assertion(input: &str, allow_after: bool) -> Option<(String, Option<String>, u8, &str)> {
    let Some(rest) = input.strip_prefix('[') else {
        return Some((String::new(), None, 0, input));
    };
    let mut bytes = rest.as_bytes();
    let mut id = Vec::new();
    let mut after: Option<Vec<u8>> = None;
    let mut side = 0u8;
    let mut param = false;
    let mut i = 0usize;
    while i < bytes.len() && bytes[i] != b']' && bytes[i] != b';' {
        let mut c = bytes[i];
        if c == b'^' {
            i += 1;
            if i >= bytes.len()
                || !matches!(
                    bytes[i],
                    b'^' | b'[' | b']' | b'(' | b')' | b',' | b';' | b'='
                )
            {
                return None;
            }
            c = bytes[i];
        } else if c == b',' {
            if !allow_after || after.is_some() {
                return None;
            }
            after = Some(Vec::new());
            i += 1;
            continue;
        } else if matches!(c, b'[' | b'(' | b')' | b'=') {
            return None;
        }
        let target = after.as_mut().unwrap_or(&mut id);
        if target.len() == 4096 {
            return None;
        }
        target.push(c);
        i += 1;
    }
    while i < bytes.len() && bytes[i] == b';' {
        param = true;
        i += 1;
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' {
            if matches!(bytes[i], b'[' | b']' | b'(' | b')' | b',' | b';' | b' ') {
                return None;
            }
            if bytes[i] == b'^' {
                i += 1;
                if i >= bytes.len()
                    || !matches!(
                        bytes[i],
                        b'^' | b'[' | b']' | b'(' | b')' | b',' | b';' | b'='
                    )
                {
                    return None;
                }
            }
            i += 1;
        }
        let key = &bytes[key_start..i];
        if key.is_empty() || i >= bytes.len() || bytes[i] != b'=' {
            return None;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != b']' && bytes[i] != b';' {
            if bytes[i] == b'^' {
                i += 1;
                if i >= bytes.len()
                    || !matches!(
                        bytes[i],
                        b'^' | b'[' | b']' | b'(' | b')' | b',' | b';' | b'='
                    )
                {
                    return None;
                }
            } else if matches!(bytes[i], b'[' | b'(' | b')' | b'=') {
                return None;
            }
            i += 1;
        }
        let val = &bytes[val_start..i];
        if val.is_empty() {
            return None;
        }
        if key == b"s" {
            if side != 0 || (val != b"a" && val != b"b") {
                return None;
            }
            side = if val == b"b" { 1 } else { 2 };
        }
    }
    if i >= bytes.len() || bytes[i] != b']' {
        return None;
    }
    bytes = &bytes[i + 1..];
    if id.is_empty() && after.as_ref().is_none_or(Vec::is_empty) && !param {
        return None;
    }
    let id_s = String::from_utf8(id).ok()?;
    let after_s = match after {
        Some(v) => Some(String::from_utf8(v).ok()?),
        None => None,
    };
    let rem = std::str::from_utf8(bytes).ok()?;
    Some((id_s, after_s, side, rem))
}

fn collect_xml_text(doc: &Document, node_idx: usize, out: &mut String, depth: usize) -> Result<()> {
    if depth > 256 {
        return Err(Error::limit("CFI assertion XML depth exceeds 256"));
    }
    let node = &doc.nodes[node_idx];
    if node.kind == NodeKind::Text {
        let s = node.text.as_deref().unwrap_or("");
        if s.len() > Limits::MAX_TEXT.saturating_sub(out.len()) {
            return Err(Error::limit("CFI assertion text exceeds byte budget"));
        }
        out.push_str(s);
        return Ok(());
    }
    let mut child = node.first_child;
    while let Some(c) = child {
        collect_xml_text(doc, c, out, depth + 1)?;
        child = doc.nodes[c].next_sibling;
    }
    Ok(())
}

struct XmlTextWalk<'a> {
    doc: &'a Document,
    text: String,
    target: CfiPoint,
    position: Option<usize>,
    desired: Option<usize>,
    result: Option<CfiPoint>,
    whitespace: bool,
    control: Option<&'a Control<'a>>,
    visited: usize,
}

impl XmlTextWalk<'_> {
    fn visit_boundary(&mut self, node: usize, offset: Option<usize>) {
        if self.target.node == node && self.target.offset == offset {
            self.position = Some(self.text.len());
        }
        if self.desired == Some(self.text.len()) && self.result.is_none() {
            self.result = Some(CfiPoint {
                node,
                offset,
                side: self.target.side,
            });
        }
    }

    fn walk(&mut self, node_idx: usize, depth: usize) -> Result<()> {
        if depth > 256 {
            return Err(Error::limit("CFI assertion XML depth exceeds 256"));
        }
        self.visited += 1;
        if (self.visited - 1).is_multiple_of(256) {
            poll_control(self.control, Stage::Read, self.visited as u64, 0)?;
        }
        let node = &self.doc.nodes[node_idx];
        if node.kind == NodeKind::Text {
            let s = node.text.as_deref().unwrap_or("");
            let mut units = 0usize;
            let mut next_check = 4096;
            for (at, ch) in s.char_indices() {
                if at >= next_check {
                    check_cancelled(self.control)?;
                    next_check = at + 4096;
                }
                self.visit_boundary(node_idx, Some(units));
                if self.desired.is_some() && self.result.is_some() {
                    return Ok(());
                }
                let is_ws = matches!(ch, ' ' | '\t' | '\n' | '\r');
                if is_ws {
                    if !self.whitespace {
                        if self.text.len() >= Limits::MAX_TEXT {
                            return Err(Error::limit("CFI assertion text exceeds byte budget"));
                        }
                        self.text.push(' ');
                    }
                } else {
                    if ch.len_utf8() > Limits::MAX_TEXT.saturating_sub(self.text.len()) {
                        return Err(Error::limit("CFI assertion text exceeds byte budget"));
                    }
                    self.text.push(ch);
                }
                self.whitespace = is_ws;
                units += ch.len_utf16();
            }
            self.visit_boundary(node_idx, Some(units));
            return Ok(());
        }
        let mut child = node.first_child;
        let mut num = 0usize;
        while let Some(c) = child {
            if self.target.node == node_idx && self.target.offset == Some(num) {
                self.position = Some(self.text.len());
            }
            self.walk(c, depth + 1)?;
            if self.desired.is_some() && self.result.is_some() {
                return Ok(());
            }
            child = self.doc.nodes[c].next_sibling;
            num += 1;
        }
        if self.target.node == node_idx && self.target.offset == Some(num) {
            self.position = Some(self.text.len());
        }
        Ok(())
    }
}

fn cfi_context(
    doc: &Document,
    chapter: usize,
    point: CfiPoint,
    context_scalars: usize,
    control: Option<&Control<'_>>,
) -> Result<(String, String)> {
    let root = doc.chapter_root_element(chapter)?;
    let mut walk = XmlTextWalk {
        doc,
        text: String::new(),
        target: point,
        position: None,
        desired: None,
        result: None,
        whitespace: false,
        control,
        visited: 0,
    };
    walk.walk(root, 0)?;
    let pos = walk
        .position
        .ok_or_else(|| Error::argument("CFI context needs a Unicode scalar boundary"))?;
    let mut start = pos;
    for _ in 0..context_scalars {
        if let Some((idx, _)) = walk.text[..start].char_indices().next_back() {
            start = idx;
        } else {
            break;
        }
    }
    let mut end = pos;
    for (i, (idx, ch)) in walk.text[pos..].char_indices().enumerate() {
        if i >= context_scalars {
            break;
        }
        end = pos + idx + ch.len_utf8();
    }
    Ok((
        walk.text[start..pos].to_owned(),
        walk.text[pos..end].to_owned(),
    ))
}

fn cfi_assertion_resolve(
    doc: &Document,
    chapter: usize,
    before: &str,
    after: &str,
    control: Option<&Control<'_>>,
    point: &mut CfiPoint,
) -> Result<()> {
    let root = doc.chapter_root_element(chapter)?;
    let mut walk = XmlTextWalk {
        doc,
        text: String::new(),
        target: *point,
        position: None,
        desired: None,
        result: None,
        whitespace: false,
        control,
        visited: 0,
    };
    walk.walk(root, 0)?;
    if let Some(pos) = walk.position
        && walk.text[..pos].ends_with(before)
        && walk.text[pos..].starts_with(after)
    {
        return Ok(());
    }
    let mut query = String::with_capacity(before.len() + after.len());
    query.push_str(before);
    query.push_str(after);
    let Some((start, _)) = find_bytes_kmp(walk.text.as_bytes(), query.as_bytes(), 0, control)?
    else {
        return Err(Error::format("CFI text assertion does not match"));
    };
    if find_bytes_kmp(walk.text.as_bytes(), query.as_bytes(), start + 1, control)?.is_some() {
        return Err(Error::format("CFI text assertion correction is ambiguous"));
    }
    let mut remap = XmlTextWalk {
        doc,
        text: String::new(),
        target: *point,
        position: None,
        desired: Some(start + before.len()),
        result: None,
        whitespace: false,
        control,
        visited: 0,
    };
    remap.walk(root, 0)?;
    *point = remap
        .result
        .ok_or_else(|| Error::format("CFI assertion position cannot be mapped"))?;
    Ok(())
}

impl Document {
    /// Map a chapter-local normalized UTF-8 byte boundary to a raw XML UTF-16 [`CfiPoint`].
    pub fn cfi_point_at(
        &self,
        chapter: usize,
        offset: usize,
        control: Option<&Control<'_>>,
    ) -> Result<CfiPoint> {
        let ch = self
            .chapters
            .get(chapter)
            .ok_or_else(|| Error::argument("Invalid CFI offset chapter"))?;
        let root_node = &self.nodes[ch.root];
        let (Some(lo), Some(hi)) = (root_node.start, root_node.end) else {
            return Err(Error::argument(
                "CFI offset is not a projected UTF-8 boundary in this chapter",
            ));
        };
        if offset < lo
            || offset > hi
            || offset > self.text.len()
            || !is_utf8_boundary(self.text.as_bytes(), offset)
        {
            return Err(Error::argument(
                "CFI offset is not a projected UTF-8 boundary in this chapter",
            ));
        }
        check_cancelled(control)?;
        let text_bytes = self.text.as_bytes();
        for (i, node) in self.nodes.iter().enumerate() {
            if node.chapter != Some(chapter) || node.kind != NodeKind::Text {
                continue;
            }
            let (Some(nstart), Some(nend)) = (node.start, node.end) else {
                continue;
            };
            let s = node.text.as_deref().unwrap_or("");
            let mut pos = nstart;
            let mut units = 0usize;
            for ch in s.chars() {
                if !is_projection_space(ch) {
                    if pos < nend && text_bytes.get(pos) == Some(&b' ') {
                        pos += 1;
                    }
                    let len = ch.len_utf8();
                    if pos > nend
                        || len > nend - pos
                        || &text_bytes[pos..pos + len] != ch.encode_utf8(&mut [0; 4]).as_bytes()
                    {
                        return Err(Error::format(
                            "CFI DOM projection does not match retained text",
                        ));
                    }
                    if offset == pos {
                        return Ok(CfiPoint {
                            node: i,
                            offset: Some(units),
                            side: 0,
                        });
                    }
                    pos += len;
                    if offset == pos {
                        return Ok(CfiPoint {
                            node: i,
                            offset: Some(units + ch.len_utf16()),
                            side: 0,
                        });
                    }
                } else if text_bytes.get(pos) == Some(&b' ') {
                    pos += 1;
                }
                units += ch.len_utf16();
            }
        }
        if lo == hi && offset == lo {
            let mut root = self.nodes[ch.root].first_child;
            while let Some(r) = root {
                if self.nodes[r].kind != NodeKind::Text {
                    return Ok(CfiPoint {
                        node: r,
                        offset: Some(0),
                        side: 0,
                    });
                }
                root = self.nodes[r].next_sibling;
            }
        }
        Err(Error::argument(
            "CFI boundary has no projected scalar mapping",
        ))
    }

    /// Map a raw XML UTF-16 [`CfiPoint`] back to its chapter-local normalized UTF-8 byte offset.
    pub fn cfi_point_offset(
        &self,
        chapter: usize,
        point: CfiPoint,
        control: Option<&Control<'_>>,
    ) -> Result<usize> {
        if chapter >= self.chapters.len() {
            return Err(Error::argument("Invalid CFI offset chapter"));
        }
        let node = self
            .nodes
            .get(point.node)
            .ok_or_else(|| Error::argument("Invalid CFI point for offset mapping"))?;
        if node.chapter != Some(chapter) || point.side > 2 {
            return Err(Error::argument("Invalid CFI point for offset mapping"));
        }
        check_cancelled(control)?;
        if node.kind != NodeKind::Text {
            let start = node
                .start
                .ok_or_else(|| Error::format("Unprojected CFI element"))?;
            let Some(child_off) = point.offset else {
                return Ok(start);
            };
            let mut child = node.first_child;
            let mut k = 0usize;
            while let Some(c) = child
                && k < child_off
            {
                child = self.nodes[c].next_sibling;
                k += 1;
            }
            if k != child_off {
                return Err(Error::argument("CFI child offset exceeds element"));
            }
            while let Some(c) = child
                && self.nodes[c].start.is_none()
            {
                child = self.nodes[c].next_sibling;
            }
            return Ok(match child {
                Some(c) => self.nodes[c].start.unwrap_or(0),
                None => node.end.unwrap_or(start),
            });
        }
        let Some(wanted_units) = point.offset else {
            return Err(Error::argument("Text CFI point requires UTF-16 offset"));
        };
        let (Some(nstart), Some(nend)) = (node.start, node.end) else {
            return Err(Error::format("Unprojected CFI text node"));
        };
        let text_bytes = self.text.as_bytes();
        let s = node.text.as_deref().unwrap_or("");
        let mut pos = nstart;
        let mut units = 0usize;
        for ch in s.chars() {
            if !is_projection_space(ch) {
                if pos < nend && text_bytes.get(pos) == Some(&b' ') {
                    pos += 1;
                }
                let len = ch.len_utf8();
                if pos > nend
                    || len > nend - pos
                    || &text_bytes[pos..pos + len] != ch.encode_utf8(&mut [0; 4]).as_bytes()
                {
                    return Err(Error::format(
                        "CFI DOM projection does not match retained text",
                    ));
                }
            }
            if units == wanted_units {
                return Ok(pos);
            }
            if !is_projection_space(ch) {
                pos += ch.len_utf8();
            } else if text_bytes.get(pos) == Some(&b' ') {
                pos += 1;
            }
            units += ch.len_utf16();
        }
        if units == wanted_units {
            Ok(pos)
        } else {
            Err(Error::argument(
                "CFI boundary has no projected scalar mapping",
            ))
        }
    }

    /// Create a chapter-local CFI content-document path component (e.g. `/4/2[id]/1:3`).
    pub fn cfi_path_create(
        &self,
        chapter: usize,
        point: CfiPoint,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        let root = self.chapter_root_element(chapter)?;
        let node_ref = self
            .nodes
            .get(point.node)
            .ok_or_else(|| Error::argument("Invalid CFI DOM point"))?;
        if node_ref.chapter != Some(chapter) || point.side > 2 {
            return Err(Error::argument("Invalid CFI DOM point"));
        }
        check_cancelled(control)?;

        let mut node = point.node;
        let mut is_text = false;
        let mut text_step = 0usize;
        let mut text_offset = 0usize;

        if node_ref.kind == NodeKind::Text {
            let len = utf16_len(node_ref.text.as_deref().unwrap_or(""));
            let off = point
                .offset
                .ok_or_else(|| Error::argument("CFI text offset exceeds UTF-16 length"))?;
            if off > len {
                return Err(Error::argument("CFI text offset exceeds UTF-16 length"));
            }
            let parent = node_ref
                .parent
                .ok_or_else(|| Error::format("Invalid or unsupported chapter-local CFI path"))?;
            is_text = true;
            text_step = 1;
            text_offset = off;
            let mut child = self.nodes[parent].first_child;
            while child != Some(point.node) {
                let Some(c) = child else {
                    return Err(Error::format(
                        "Invalid or unsupported chapter-local CFI path",
                    ));
                };
                if self.nodes[c].kind == NodeKind::Text {
                    text_offset += utf16_len(self.nodes[c].text.as_deref().unwrap_or(""));
                } else {
                    text_step += 2;
                    text_offset = off;
                }
                child = self.nodes[c].next_sibling;
            }
            node = parent;
        } else if let Some(boundary) = point.offset {
            is_text = true;
            text_step = 1;
            let mut child = self.nodes[node].first_child;
            let mut seen = 0usize;
            while let Some(c) = child
                && seen < boundary
            {
                if self.nodes[c].kind == NodeKind::Text {
                    text_offset += utf16_len(self.nodes[c].text.as_deref().unwrap_or(""));
                } else {
                    text_step += 2;
                    text_offset = 0;
                }
                child = self.nodes[c].next_sibling;
                seen += 1;
            }
            if seen != boundary {
                return Err(Error::argument("CFI child boundary exceeds element length"));
            }
        }

        let mut chain = Vec::new();
        while node != root {
            if chain.len() >= 256
                || matches!(self.nodes[node].kind, NodeKind::Chapter | NodeKind::Text)
            {
                return Err(Error::format(
                    "Invalid or unsupported chapter-local CFI path",
                ));
            }
            chain.push(node);
            node = self.nodes[node]
                .parent
                .ok_or_else(|| Error::format("Invalid or unsupported chapter-local CFI path"))?;
        }

        let mut out = String::new();
        for (idx, &target) in chain.iter().rev().enumerate() {
            let parent = self.nodes[target]
                .parent
                .ok_or_else(|| Error::format("Invalid or unsupported chapter-local CFI path"))?;
            let mut ordinal = 0usize;
            let mut child = self.nodes[parent].first_child;
            let mut found = false;
            while let Some(c) = child {
                if self.nodes[c].kind != NodeKind::Text {
                    ordinal += 2;
                }
                if c == target {
                    found = true;
                    break;
                }
                child = self.nodes[c].next_sibling;
            }
            if !found {
                return Err(Error::format(
                    "Invalid or unsupported chapter-local CFI path",
                ));
            }
            let side = if idx + 1 == chain.len() && !is_text {
                point.side
            } else {
                0
            };
            push_step(&mut out, ordinal, node_id(self, target), side)?;
        }

        if is_text {
            push_step(&mut out, text_step, None, 0)?;
            out.push(':');
            out.push_str(&text_offset.to_string());
            if point.side != 0 {
                out.push_str(if point.side == 1 { "[;s=b]" } else { "[;s=a]" });
            }
        } else if chain.is_empty() && point.side != 0 {
            return Err(Error::argument(
                "A root-only CFI point cannot carry side bias",
            ));
        }
        if out.len() > CFI_MAX {
            return Err(Error::limit("CFI path exceeds size limit"));
        }
        check_cancelled(control)?;
        Ok(out)
    }

    /// Resolve a chapter-local CFI path component inside `chapter`.
    pub fn cfi_path_resolve(
        &self,
        chapter: usize,
        path: &str,
        control: Option<&Control<'_>>,
    ) -> Result<CfiPoint> {
        let mut node = self.chapter_root_element(chapter)?;
        if path.len() > CFI_MAX {
            return Err(Error::limit("CFI path exceeds size limit"));
        }
        if !path.is_empty() {
            Cfi::parse(path).map_err(|(_, e)| e)?;
        }
        let mut result = CfiPoint {
            node,
            offset: None,
            side: 0,
        };
        let mut rest = path;
        let mut depth = 0usize;
        check_cancelled(control)?;
        while !rest.is_empty() {
            depth += 1;
            if depth > 256 {
                return Err(Error::format(
                    "Invalid or unsupported chapter-local CFI path",
                ));
            }
            let Some(after_slash) = rest.strip_prefix('/') else {
                return Err(Error::format(
                    "Invalid or unsupported chapter-local CFI path",
                ));
            };
            let Some((index, rem)) = parse_step_int(after_slash) else {
                return Err(Error::format(
                    "Invalid or unsupported chapter-local CFI path",
                ));
            };
            rest = rem;
            if index & 1 == 1 {
                let mut offset = 0usize;
                if let Some(after_colon) = rest.strip_prefix(':') {
                    let Some((o, rem2)) = parse_step_int(after_colon) else {
                        return Err(Error::format(
                            "Invalid or unsupported chapter-local CFI path",
                        ));
                    };
                    offset = o;
                    rest = rem2;
                }
                let Some((before, after, side, rem3)) = parse_assertion(rest, true) else {
                    return Err(Error::format(
                        "Invalid or unsupported chapter-local CFI path",
                    ));
                };
                if !rem3.is_empty() {
                    return Err(Error::format(
                        "Invalid or unsupported chapter-local CFI path",
                    ));
                }
                let located = self.resolve_text_chunk(node, index, offset);
                if let Some(pt) = located {
                    result = CfiPoint {
                        node: pt.node,
                        offset: pt.offset,
                        side,
                    };
                } else if before.is_empty() && after.as_deref().is_none_or(str::is_empty) {
                    return Err(Error::format(
                        "Invalid or unsupported chapter-local CFI path",
                    ));
                } else {
                    result = CfiPoint {
                        node: usize::MAX,
                        offset: None,
                        side,
                    };
                }
                if !before.is_empty() || after.as_deref().is_some_and(|s| !s.is_empty()) {
                    cfi_assertion_resolve(
                        self,
                        chapter,
                        &before,
                        after.as_deref().unwrap_or(""),
                        control,
                        &mut result,
                    )?;
                }
                break;
            }
            let mut ordinal = 0usize;
            let mut children = 0usize;
            let mut selected = None;
            let mut child = self.nodes[node].first_child;
            while let Some(c) = child {
                children += 1;
                if self.nodes[c].kind != NodeKind::Text {
                    ordinal += 2;
                    if ordinal == index {
                        selected = Some(c);
                    }
                }
                child = self.nodes[c].next_sibling;
            }
            let Some((id, _, side, rem2)) = parse_assertion(rest, false) else {
                return Err(Error::format(
                    "Invalid or unsupported chapter-local CFI path",
                ));
            };
            rest = rem2;
            if !id.is_empty() {
                let actual = selected.and_then(|s| node_id(self, s));
                if actual != Some(id.as_str()) {
                    let mut unique = None;
                    for (i, cand) in self.nodes.iter().enumerate() {
                        if cand.chapter == Some(chapter)
                            && cand.kind != NodeKind::Text
                            && node_id(self, i) == Some(id.as_str())
                        {
                            if unique.is_some() {
                                return Err(Error::format(
                                    "Invalid or unsupported chapter-local CFI path",
                                ));
                            }
                            unique = Some(i);
                        }
                    }
                    selected = Some(unique.ok_or_else(|| {
                        Error::format("Invalid or unsupported chapter-local CFI path")
                    })?);
                }
            }
            let Some(sel) = selected else {
                if !rest.is_empty() || !id.is_empty() || (index != 0 && index != ordinal + 2) {
                    return Err(Error::format(
                        "Invalid or unsupported chapter-local CFI path",
                    ));
                }
                result = CfiPoint {
                    node,
                    offset: Some(if index == 0 { 0 } else { children }),
                    side,
                };
                break;
            };
            if side != 0 && !rest.is_empty() {
                return Err(Error::format(
                    "Invalid or unsupported chapter-local CFI path",
                ));
            }
            node = sel;
            result = CfiPoint {
                node,
                offset: None,
                side,
            };
            if !rest.is_empty() && !rest.starts_with('/') {
                return Err(Error::format(
                    "Invalid or unsupported chapter-local CFI path",
                ));
            }
        }
        check_cancelled(control)?;
        Ok(result)
    }

    fn resolve_text_chunk(
        &self,
        parent: usize,
        index: usize,
        mut offset: usize,
    ) -> Option<CfiPoint> {
        let mut child = self.nodes[parent].first_child;
        let mut ordinal = 1usize;
        let mut boundary = 0usize;
        let mut saw_text = false;
        while let Some(c) = child {
            if self.nodes[c].kind == NodeKind::Text {
                if ordinal == index {
                    let len = utf16_len(self.nodes[c].text.as_deref().unwrap_or(""));
                    saw_text = true;
                    if offset <= len {
                        return Some(CfiPoint {
                            node: c,
                            offset: Some(offset),
                            side: 0,
                        });
                    }
                    offset -= len;
                }
            } else {
                if ordinal == index {
                    return if offset == 0 && !saw_text {
                        Some(CfiPoint {
                            node: parent,
                            offset: Some(boundary),
                            side: 0,
                        })
                    } else {
                        None
                    };
                }
                ordinal += 2;
            }
            child = self.nodes[c].next_sibling;
            boundary += 1;
        }
        if ordinal == index && offset == 0 && !saw_text {
            Some(CfiPoint {
                node: parent,
                offset: Some(boundary),
                side: 0,
            })
        } else {
            None
        }
    }

    /// Create a quoted chapter-local CFI path carrying `1..=32` context scalars per side.
    pub fn cfi_path_create_quoted(
        &self,
        chapter: usize,
        point: CfiPoint,
        context_scalars: usize,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        if point.side > 2 || point.offset.is_none() || context_scalars == 0 || context_scalars > 32
        {
            return Err(Error::argument(
                "Quoted CFI needs a text boundary and 1..32 context scalars",
            ));
        }
        let bare = CfiPoint { side: 0, ..point };
        let mut out = self.cfi_path_create(chapter, bare, control)?;
        let (before, after) = cfi_context(self, chapter, point, context_scalars, control)?;
        if !before.is_empty() || !after.is_empty() || point.side != 0 {
            out.push('[');
            if !before.is_empty() || !after.is_empty() {
                escape_cfi_value(&mut out, &before)?;
                if !after.is_empty() {
                    out.push(',');
                    escape_cfi_value(&mut out, &after)?;
                }
            }
            if point.side != 0 {
                out.push_str(if point.side == 1 { ";s=b" } else { ";s=a" });
            }
            out.push(']');
        }
        if out.len() > CFI_MAX {
            return Err(Error::limit("Quoted CFI exceeds size limit"));
        }
        Ok(out)
    }

    /// Create a full package-spine EPUB CFI (`epubcfi(/6/4[...]!/...)`).
    pub fn cfi_create(
        &self,
        chapter: usize,
        point: CfiPoint,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        self.cfi_create_inner(chapter, point, 0, control)
    }

    /// Create a quoted full package-spine EPUB CFI (`1..=32` context scalars per side).
    pub fn cfi_create_quoted(
        &self,
        chapter: usize,
        point: CfiPoint,
        context_scalars: usize,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        if context_scalars == 0 || context_scalars > 32 {
            return Err(Error::argument("Quoted CFI requires 1..32 context scalars"));
        }
        self.cfi_create_inner(chapter, point, context_scalars, control)
    }

    fn cfi_create_inner(
        &self,
        chapter: usize,
        point: CfiPoint,
        context_scalars: usize,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        let package = self
            .package_doc
            .as_deref()
            .ok_or_else(|| Error::format("Full CFI requires an original EPUB package"))?;
        let (_, spine_node) = package_mapping(self, package, Some(chapter), None)?;
        let prefix = package.cfi_path_create(
            0,
            CfiPoint {
                node: spine_node,
                offset: None,
                side: 0,
            },
            control,
        )?;
        let suffix = if context_scalars > 0 {
            self.cfi_path_create_quoted(chapter, point, context_scalars, control)?
        } else {
            self.cfi_path_create(chapter, point, control)?
        };
        let full = format!("epubcfi({prefix}!{suffix})");
        if full.len() > CFI_MAX {
            return Err(Error::limit("Full CFI exceeds size limit"));
        }
        Ok(full)
    }

    /// Resolve a full package-spine EPUB CFI (`epubcfi(...)`) to `(chapter, CfiPoint)`.
    ///
    /// Range CFIs resolve to their start endpoint.
    pub fn cfi_resolve(
        &self,
        cfi: &str,
        control: Option<&Control<'_>>,
    ) -> Result<(usize, CfiPoint)> {
        let parsed = Cfi::parse(cfi).map_err(|(_, e)| e)?;
        if parsed.is_range() {
            let (start, _) = parsed.endpoints();
            return self.cfi_resolve(&start, control);
        }
        if !cfi.starts_with("epubcfi(") || !cfi.ends_with(')') {
            return Err(Error::format("Full CFI requires epubcfi(...) wrapper"));
        }
        let inner = &cfi[8..cfi.len() - 1];
        let mut bang = None;
        let mut bracket = false;
        let bytes = inner.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'^' {
                i += 2;
                continue;
            }
            if bytes[i] == b'[' {
                bracket = true;
            } else if bytes[i] == b']' {
                bracket = false;
            } else if !bracket && bytes[i] == b'!' {
                if bang.is_some() {
                    return Err(Error::format("Full CFI contains multiple indirections"));
                }
                bang = Some(i);
            }
            i += 1;
        }
        let Some(bang_pos) = bang.filter(|_| !bracket) else {
            return Err(Error::format("Full CFI requires one ! indirection"));
        };
        let prefix = &inner[..bang_pos];
        let suffix = &inner[bang_pos + 1..];
        let package = self
            .package_doc
            .as_deref()
            .ok_or_else(|| Error::format("Full CFI requires an original EPUB package"))?;
        let prefix_point = package.cfi_path_resolve(0, prefix, control)?;
        if prefix_point.offset.is_some() || prefix_point.side != 0 {
            return Err(Error::format("Invalid CFI spine step"));
        }
        let (chapter, _) = package_mapping(self, package, None, Some(prefix_point.node))?;
        let point = self.cfi_path_resolve(chapter, suffix, control)?;
        Ok((chapter, point))
    }

    /// Create a simple EPUB CFI range across one or more spine chapters.
    pub fn cfi_range_create(
        &self,
        range: CfiRange,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        if range.start.side != 0 || range.end.side != 0 {
            return Err(Error::argument(
                "CFI ranges cannot carry endpoint side bias",
            ));
        }
        let a = self.cfi_create(range.start_chapter, range.start, control)?;
        let b = self.cfi_create(range.end_chapter, range.end, control)?;
        join_cfi_range(&a, &b)
    }

    /// Resolve a simple EPUB CFI range `epubcfi(P,S,E)`.
    pub fn cfi_range_resolve(&self, cfi: &str, control: Option<&Control<'_>>) -> Result<CfiRange> {
        let parsed = Cfi::parse(cfi).map_err(|(_, e)| e)?;
        if !parsed.is_range() || !cfi.starts_with("epubcfi(") {
            return Err(Error::format("Expected wrapped EPUB CFI range"));
        }
        let (a, b) = parsed.endpoints();
        let (start_chapter, start) = self.cfi_resolve(&a, control)?;
        let (end_chapter, end) = self.cfi_resolve(&b, control)?;
        if start.side != 0 || end.side != 0 {
            return Err(Error::format("CFI range endpoints cannot carry side bias"));
        }
        let canon_a = self.cfi_create(start_chapter, start, control)?;
        let canon_b = self.cfi_create(end_chapter, end, control)?;
        if compare_cfi_points(&canon_a, &canon_b) == std::cmp::Ordering::Greater {
            return Err(Error::format("CFI range endpoints are reversed"));
        }
        Ok(CfiRange {
            start_chapter,
            end_chapter,
            start,
            end,
        })
    }

    /// Helper: collect concatenated raw XML text inside `node_idx`.
    pub fn raw_text_of(&self, node_idx: usize) -> Result<String> {
        let mut out = String::new();
        collect_xml_text(self, node_idx, &mut out, 0)?;
        Ok(out)
    }
}

fn package_mapping(
    doc: &Document,
    package: &Document,
    wanted_chapter: Option<usize>,
    wanted_node: Option<usize>,
) -> Result<(usize, usize)> {
    let root = package.chapter_root_element(0)?;
    let mut spine = None;
    let mut child = package.nodes[root].first_child;
    while let Some(c) = child {
        let name = package.nodes[c].name.as_deref().unwrap_or("");
        if local_name(name) == "spine" {
            if spine.is_some() {
                return Err(Error::format("EPUB package has multiple spine elements"));
            }
            spine = Some(c);
        }
        child = package.nodes[c].next_sibling;
    }
    let spine = spine.ok_or_else(|| Error::format("EPUB package has no spine"))?;
    let mut next = 0usize;
    let mut matched = None;
    let mut item = package.nodes[spine].first_child;
    while let Some(c) = item {
        let name = package.nodes[c].name.as_deref().unwrap_or("");
        if local_name(name) == "itemref" {
            let idref = package.nodes[c].attribute("idref");
            while next < doc.chapters.len() && !doc.chapters[next].in_spine {
                next += 1;
            }
            if next >= doc.chapters.len() {
                return Err(Error::format("EPUB spine does not match chapters"));
            }
            let res_idx = doc.chapters[next]
                .resource
                .ok_or_else(|| Error::format("EPUB spine chapter missing resource"))?;
            if idref != Some(doc.resources[res_idx].id.as_str()) {
                return Err(Error::format("EPUB spine idref mismatch"));
            }
            if wanted_chapter == Some(next) || wanted_node == Some(c) {
                matched = Some((next, c));
            }
            next += 1;
        }
        item = package.nodes[c].next_sibling;
    }
    while next < doc.chapters.len() && !doc.chapters[next].in_spine {
        next += 1;
    }
    if next != doc.chapters.len() {
        return Err(Error::format("EPUB spine does not match chapters"));
    }
    matched.ok_or_else(|| Error::format("CFI chapter is not in the EPUB spine"))
}

fn next_cfi_token(s: &str) -> (u8, usize, &str) {
    let mut rest = s;
    while let Some(after) = rest.strip_prefix('[') {
        let bytes = after.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() && bytes[i] != b']' {
            if bytes[i] == b'^' && i + 1 < bytes.len() {
                i += 1;
            }
            i += 1;
        }
        rest = if i < bytes.len() { &after[i + 1..] } else { "" };
    }
    if let Some(after) = rest.strip_prefix(':') {
        let (v, rem) = parse_step_int(after).unwrap_or((0, after));
        (1, v, rem)
    } else if let Some(after) = rest.strip_prefix('/') {
        let (v, rem) = parse_step_int(after).unwrap_or((0, after));
        (2, v, rem)
    } else if let Some(after) = rest.strip_prefix('!') {
        (3, 0, after)
    } else {
        (0, 0, rest)
    }
}

fn compare_cfi_points(a: &str, b: &str) -> std::cmp::Ordering {
    let mut pa = &a[8..a.len() - 1];
    let mut pb = &b[8..b.len() - 1];
    loop {
        let (ka, va, ra) = next_cfi_token(pa);
        let (kb, vb, rb) = next_cfi_token(pb);
        let ord = ka.cmp(&kb).then(va.cmp(&vb));
        if ord != std::cmp::Ordering::Equal || ka == 0 {
            return ord;
        }
        pa = ra;
        pb = rb;
    }
}

fn step_end(s: &str) -> usize {
    if s.starts_with('!') {
        return 1;
    }
    let Some(after) = s.strip_prefix('/') else {
        return 0;
    };
    let Some((_, mut rest)) = parse_step_int(after) else {
        return 0;
    };
    if let Some(in_br) = rest.strip_prefix('[') {
        let bytes = in_br.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() && bytes[i] != b']' {
            if bytes[i] == b'^' && i + 1 < bytes.len() {
                i += 1;
            }
            i += 1;
        }
        rest = if i < bytes.len() { &in_br[i + 1..] } else { "" };
    }
    s.len() - rest.len()
}

fn join_cfi_range(a: &str, b: &str) -> Result<String> {
    if compare_cfi_points(a, b) == std::cmp::Ordering::Greater {
        return Err(Error::argument("CFI range endpoints are reversed"));
    }
    let pa = &a[8..a.len() - 1];
    let pb = &b[8..b.len() - 1];
    let mut shared = 0usize;
    while (pa[shared..].starts_with('/') || pa[shared..].starts_with('!'))
        && (pb[shared..].starts_with('/') || pb[shared..].starts_with('!'))
    {
        let ea = step_end(&pa[shared..]);
        let eb = step_end(&pb[shared..]);
        if ea == 0 || ea != eb || pa[shared..shared + ea] != pb[shared..shared + eb] {
            break;
        }
        shared += ea;
    }
    if shared > 0 && pa.as_bytes()[shared - 1] == b'!' {
        shared -= 1;
    }
    if shared == 0 {
        return Err(Error::format("CFI range has no common parent prefix"));
    }
    let out = format!(
        "epubcfi({},{},{})",
        &pa[..shared],
        &pa[shared..],
        &pb[shared..]
    );
    if out.len() > CFI_MAX {
        return Err(Error::limit("CFI range exceeds size limit"));
    }
    Ok(out)
}
