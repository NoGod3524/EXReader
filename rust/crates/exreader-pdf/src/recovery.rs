// SPDX-License-Identifier: MIT
//! Read-only recovery for damaged PDF framing. Writers never use the reconstructed index.
use crate::edit::{
    EditDocument, MAX_OBJECTS, Parser, PdfDict, PdfValue, decode_stream_data, write_dict,
};
use crate::{PdfDocument, PdfOpenOptions};
use exreader_core::error::{Control, Error, Limits, Result, Status, check_cancelled};
use exreader_core::source::read_file_limited;
use std::{collections::BTreeMap, io::Write, path::Path};

fn invalid() -> Error {
    Error::format("Invalid PDF recovery structure")
}
impl PdfDocument {
    /// Open a file with the native reader's bounded framing recovery policy.
    pub fn open_reader(
        path: impl AsRef<Path>,
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let path = path.as_ref();
        let title = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::reader_bytes(
            read_file_limited(path, Limits::MAX_INPUT)?,
            title,
            options,
            control,
        )
    }
    /// Open bytes with the native reader's bounded framing recovery policy.
    pub fn open_reader_memory(
        data: &[u8],
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        if data.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("Input exceeds 128 MiB"));
        }
        Self::reader_bytes(data.to_vec(), String::new(), options, control)
    }
    fn reader_bytes(
        data: Vec<u8>,
        title: String,
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let base = data
            .windows(5)
            .take(1024)
            .position(|w| w == b"%PDF-")
            .ok_or_else(invalid)?;
        let bytes = &data[base..];
        let finish = |mut pdf: Self| {
            for page in &pdf.pages {
                page.as_ref().map_err(Clone::clone)?;
            }
            pdf.native_reader = true;
            Ok(pdf)
        };
        let preflight = match EditDocument::open_reader(bytes) {
            Ok(mut doc) => {
                // A well-framed object stream with an invalid catalog index is
                // malformed. Never rediscover a different catalog by scanning it.
                if !doc.is_encrypted() && doc.compressed_root() && doc.validate_root().is_ok() {
                    doc.catalog()?;
                }
                if !doc.is_encrypted()
                    && let Ok(catalog) = doc.catalog()
                    && let Some(raw) = catalog.as_dict().and_then(|d| d.get(b"Pages"))
                    && let Ok(tree) = doc.resolve(raw)
                    && let Some(tree) = tree.as_dict()
                    && let Some(count) = doc.dict_get(tree, b"Count")?.and_then(|v| v.as_int())
                    && count > i64::try_from(Limits::MAX_PAGES).unwrap_or(i64::MAX)
                {
                    return Err(Error::format("PDF Pages Count exceeds 10000"));
                }
                match preflight(&mut doc, control) {
                    Ok(()) => Ok(doc),
                    Err(error) if doc.invalid_compressed_member() => return Err(error),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        match preflight {
            Ok(mut doc) => {
                Self::check_open_input(bytes, options, control)?;
                doc.finish_preflight();
                let summary = crate::validate::structure_from(doc, control)?;
                let input = if base == 0 { data } else { bytes.to_vec() };
                return finish(Self::from_validated(
                    input, title, options, control, summary,
                )?);
            }
            Err(e) if e.status != Status::Format => return Err(e),
            _ => {}
        }
        let mut index = Index::default();
        let fixed = match index.scan(bytes, control) {
            Ok(()) => index.finish(bytes, control)?,
            Err(e) if e.status == Status::Format && index.checkpoint > 0 => {
                // Discard all objects from an unfinished incremental update.
                bytes[..index.checkpoint].to_vec()
            }
            Err(e) => return Err(e),
        };
        finish(Self::open_bytes_with_title(fixed, title, options, control)?)
    }
}

fn preflight(doc: &mut EditDocument<'_>, control: Option<&Control<'_>>) -> Result<()> {
    if !doc.input().trim_ascii_end().ends_with(b"%%EOF") {
        return Err(invalid());
    }
    doc.validate_root()?;
    if doc.is_encrypted() {
        if let Some(encryption) = doc.trailer().get(b"Encrypt").cloned()
            && let Some(d) = doc.resolve(&encryption)?.as_dict()
            && !d.contains(b"Filter")
        {
            return Err(Error::unsupported("Unsupported PDF security handler"));
        }
        if doc.input()[doc.startxref()..].starts_with(b"xref")
            && !doc.input()[doc.startxref()..]
                .windows(8)
                .any(|w| w == b"/Encrypt")
        {
            return Err(invalid());
        }
    } else {
        for page in doc.pages()? {
            check_cancelled(control)?;
            if let Some(raw) = page.dict.get(b"Contents") {
                let contents = doc.resolved(raw)?;
                if let Some(array) = contents.as_array() {
                    for item in array {
                        doc.resolve(item)?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Index {
    offsets: BTreeMap<u32, (u16, usize)>,
    trailer: PdfDict,
    catalog: Option<PdfValue>,
    has_security: bool,
    checkpoint: usize,
    xref_stream: Option<usize>,
    extra: Vec<u8>,
    count: usize,
    lengths: Vec<(u32, u16)>,
}
impl Index {
    fn scan(&mut self, data: &[u8], control: Option<&Control<'_>>) -> Result<()> {
        let encrypted = data.windows(8).any(|w| w == b"/Encrypt");
        let mut p = Parser::new(data, 0, Some(0));
        loop {
            skip_boundary_space(&mut p, data);
            if p.pos == data.len() {
                break;
            }
            check_cancelled(control)?;
            let at = p.pos;
            let table = p.consume_keyword(b"xref");
            if table {
                let rest = &data[p.pos..];
                if let Some(i) = rest.windows(7).position(|w| w == b"trailer") {
                    p.pos += i;
                } else if partial_table(rest) && self.checkpoint == 0 {
                    break;
                } else {
                    return Err(invalid());
                }
            }
            if p.consume_keyword(b"trailer") {
                let dict = p.parse_value(0)?.into_dict().ok_or_else(invalid)?;
                if dict.get(b"Prev").and_then(PdfValue::as_int) == i64::try_from(at).ok() {
                    self.checkpoint = 0;
                    return Err(invalid());
                }
                if let Some(raw) = dict.get(b"XRefStm") {
                    // A hybrid trailer's supplemental stream participates in the
                    // same revision. Validate its row layout before recovering.
                    let offset = raw
                        .as_int()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|&n| n < data.len())
                        .ok_or_else(invalid)?;
                    crate::edit::parse_xref_stream(
                        data,
                        offset,
                        &mut std::collections::HashMap::new(),
                        data.len(),
                    )?;
                }
                self.merge(&dict)?;
                continue;
            }
            if p.consume_keyword(b"startxref") {
                // Linearized PDFs use zero as a placeholder after the
                // first-page cross-reference section. Recovery builds its
                // own index, so the placeholder is not an offset to follow.
                // Nonzero pointers into the signature are invalid even in
                // an update following an otherwise complete revision.
                if matches!(p.parse_unsigned()?, 1..=7) {
                    self.checkpoint = 0;
                    return Err(invalid());
                }
                let tail = data[p.pos..].trim_ascii_start();
                if b"%%EOF".starts_with(tail) {
                    break;
                }
                if !tail.starts_with(b"%%EOF") {
                    return Err(invalid());
                }
                p.pos = data.len() - tail.len() + 5;
                self.checkpoint = p.pos;
                continue;
            }
            let id = u32::try_from(p.parse_unsigned()?).map_err(|_| invalid())?;
            let generation = u16::try_from(p.parse_unsigned()?).map_err(|_| invalid())?;
            p.expect_keyword(b"obj")?;
            let value = p.parse_value(0)?;
            let mut offset = at;
            if let Some(dict) = value.as_dict() {
                let kind = dict.get(b"Type").and_then(PdfValue::as_name);
                if dict.get(b"Filter").and_then(PdfValue::as_name) == Some(b"Standard") {
                    self.has_security = true;
                }
                if kind == Some(b"XRef") {
                    self.merge(dict)?;
                    self.xref_stream = Some(at);
                }
                if p.consume_keyword(b"stream") {
                    p.consume_stream_eol()?;
                    let start = p.pos;
                    let len = dict.get(b"Length");
                    if let Some(pair) = len.and_then(EditDocument::reference_id) {
                        self.lengths.push(pair);
                    }
                    let declared = len
                        .and_then(PdfValue::as_int)
                        .and_then(|n| usize::try_from(n).ok());
                    let end = stream_end(&mut p, data, declared, control)?;
                    if declared != Some(end - start) {
                        let mut adjusted = dict.clone();
                        adjusted.insert(
                            b"Length",
                            PdfValue::int(i64::try_from(end - start).map_err(|_| invalid())?),
                        );
                        offset = data.len() + 1 + self.extra.len();
                        writeln!(self.extra, "{id} {generation} obj").unwrap();
                        write_dict(&mut self.extra, &adjusted, data, &[]);
                        self.extra.extend_from_slice(b"\nstream\n");
                        self.extra.extend_from_slice(&data[start..end]);
                        self.extra.extend_from_slice(b"\nendstream\nendobj\n");
                    }
                    if kind == Some(b"ObjStm") && !self.has_security && !encrypted {
                        self.expand(dict, &data[start..end], data.len() + 1, control)?;
                    }
                }
            }
            if !boundary_keyword(&mut p, data, b"endobj") {
                return Err(invalid());
            }
            self.add(id, generation, offset, &value)?;
            if (data.len() + self.extra.len()) as u64 > Limits::MAX_INPUT {
                return Err(Error::limit("Recovered PDF exceeds input limit"));
            }
        }
        Ok(())
    }
    fn merge(&mut self, d: &PdfDict) -> Result<()> {
        if d.get(b"Size")
            .and_then(PdfValue::as_int)
            .is_some_and(|s| s > i64::from(MAX_OBJECTS))
        {
            return Err(Error::limit("PDF trailer Size exceeds limit"));
        }
        for key in [b"Root".as_slice(), b"Info", b"ID", b"Encrypt"] {
            if let Some(value) = d.get(key) {
                if key == b"Encrypt"
                    && (value.is_null()
                        || self.trailer.get(key).is_some_and(|old| {
                            EditDocument::reference_id(old) != EditDocument::reference_id(value)
                        }))
                {
                    return Err(invalid());
                }
                if key == b"Root" && !value.is_ref() {
                    continue;
                }
                self.trailer.insert(key, value.clone());
            }
        }
        Ok(())
    }
    fn add(&mut self, id: u32, generation: u16, offset: usize, v: &PdfValue) -> Result<()> {
        self.count += 1;
        if self.count > Limits::MAX_NODES || id >= MAX_OBJECTS {
            return Err(Error::limit("PDF recovery object limit"));
        }
        if id == 0 {
            return Err(invalid());
        }
        if self.offsets.get(&id).is_none_or(|&(g, _)| g <= generation) {
            self.offsets.insert(id, (generation, offset));
            if v.as_dict()
                .and_then(|d| d.get(b"Type"))
                .and_then(PdfValue::as_name)
                == Some(b"Catalog")
            {
                self.catalog = Some(PdfValue::reference(id, generation));
            }
        }
        Ok(())
    }

    fn expand(
        &mut self,
        dict: &PdfDict,
        raw: &[u8],
        base: usize,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let integer = |key: &[u8]| {
            dict.get(key)
                .and_then(PdfValue::as_int)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(invalid)
        };
        let count = integer(b"N")?;
        let first = integer(b"First")?;
        if count > Limits::MAX_NODES {
            return Err(Error::limit("Object stream exceeds object limit"));
        }
        let plain = decode_stream_data(dict, raw)?;
        let mut header = Parser::new(plain.get(..first).ok_or_else(invalid)?, 0, None);
        // Rebuilding without an authoritative type-2 xref cannot
        // disambiguate duplicate object numbers in the same stream.
        let mut seen = std::collections::HashSet::new();
        let mut last = first;
        for _ in 0..count {
            check_cancelled(control)?;
            let id = u32::try_from(header.parse_unsigned()?).map_err(|_| invalid())?;
            let pos = usize::try_from(header.parse_unsigned()?)
                .ok()
                .and_then(|n| n.checked_add(first))
                .ok_or_else(invalid)?;
            if pos < last || pos >= plain.len() || !seen.insert(id) {
                return Err(invalid());
            }
            let mut parser = Parser::new(&plain, pos, None);
            let v = parser.parse_value(0)?;
            self.add(id, 0, base + self.extra.len(), &v)?;
            last = parser.pos;
            if (base + self.extra.len() + last - pos) as u64 > Limits::MAX_INPUT {
                return Err(Error::limit("Recovered PDF exceeds input limit"));
            }
            writeln!(self.extra, "{id} 0 obj").unwrap();
            self.extra.extend_from_slice(&plain[pos..last]);
            self.extra.extend_from_slice(b"\nendobj\n");
        }
        Ok(())
    }
    fn finish(mut self, data: &[u8], control: Option<&Control<'_>>) -> Result<Vec<u8>> {
        if self.has_security && !self.trailer.contains(b"Encrypt") {
            return Err(invalid());
        }
        if let Some(at) = self.xref_stream
            && self.trailer.contains(b"Encrypt")
        {
            let mut out = data.to_vec();
            writeln!(out, "\nstartxref\n{at}\n%%EOF").unwrap();
            return Ok(out);
        }
        for (id, generation) in &self.lengths {
            let &(g, pos) = self.offsets.get(id).ok_or_else(invalid)?;
            if *generation != g {
                return Err(invalid());
            }
            let mut p = if pos < data.len() {
                Parser::new(data, pos, None)
            } else {
                Parser::new(
                    &self.extra,
                    pos.checked_sub(data.len() + 1).ok_or_else(invalid)?,
                    None,
                )
            };
            p.parse_unsigned()?;
            p.parse_unsigned()?;
            p.expect_keyword(b"obj")?;
            if p.parse_value(0)?.as_int().is_none() {
                return Err(invalid());
            }
        }
        if !self.trailer.contains(b"Root") {
            self.trailer
                .insert(b"Root", self.catalog.ok_or_else(invalid)?);
        }
        let max = *self.offsets.keys().next_back().ok_or_else(invalid)?;
        self.trailer
            .insert(b"Size", PdfValue::int(i64::from(max) + 1));
        let mut out = data.to_vec();
        out.push(b'\n');
        out.append(&mut self.extra);
        let at = out.len();
        out.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \n");
        for (id, (g, pos)) in self.offsets {
            check_cancelled(control)?;
            writeln!(out, "{id} 1\n{pos:010} {g:05} n ").unwrap();
        }
        out.extend_from_slice(b"trailer\n");
        write_dict(&mut out, &self.trailer, data, &[]);
        writeln!(out, "\nstartxref\n{at}\n%%EOF").unwrap();
        Ok(out)
    }
}

fn partial_table(data: &[u8]) -> bool {
    let mut fields = data
        .split(u8::is_ascii_whitespace)
        .filter(|w| !w.is_empty());
    if fields.next() != Some(b"0")
        || !fields
            .next()
            .is_some_and(|n| n.iter().all(u8::is_ascii_digit))
        || fields.next() != Some(b"0000000000")
        || fields.next() != Some(b"65535")
        || fields.next() != Some(b"f")
    {
        return false;
    }
    while let Some(offset) = fields.next() {
        if offset.len() > 10 || !offset.iter().all(u8::is_ascii_digit) {
            return false;
        }
        let Some(g) = fields.next() else { return true };
        if offset.len() != 10 || g.len() > 5 || !g.iter().all(u8::is_ascii_digit) {
            return false;
        }
        let Some(kind) = fields.next() else {
            return true;
        };
        if g.len() != 5 || kind != b"n" {
            return false;
        }
    }
    true
}
// NUL is PDF white space, but not ASCII white space. Recognize it
// only at structural boundaries. In particular, never trim a binary
// stream or normalize bytes in strings during recovery.
fn skip_boundary_space(p: &mut Parser<'_>, data: &[u8]) {
    p.skip_ws();
    while data.get(p.pos) == Some(&0) {
        p.pos += 1;
        p.skip_ws();
    }
}

fn boundary_keyword(p: &mut Parser<'_>, data: &[u8], word: &[u8]) -> bool {
    skip_boundary_space(p, data);
    if p.consume_keyword(word) {
        return true;
    }
    if data[p.pos..]
        .strip_prefix(word)
        .is_some_and(|tail| tail.first() == Some(&0))
    {
        p.pos += word.len();
        return true;
    }
    false
}

fn stream_end(
    p: &mut Parser<'_>,
    data: &[u8],
    declared: Option<usize>,
    control: Option<&Control<'_>>,
) -> Result<usize> {
    let start = p.pos;
    if let Some(end) = declared
        .and_then(|n| start.checked_add(n))
        .filter(|&n| n < data.len())
    {
        p.pos = end;
        if boundary_keyword(p, data, b"endstream") {
            return Ok(end);
        }
    }
    for (i, window) in data[start..].windows(9).enumerate() {
        if i.is_multiple_of(65536) {
            check_cancelled(control)?;
        }
        let pos = start + i;
        if window == b"endstream" && matches!(data[pos - 1], b'\r' | b'\n') {
            p.pos = pos;
            if boundary_keyword(p, data, b"endstream") {
                let after = p.pos;
                if boundary_keyword(p, data, b"endobj") {
                    p.pos = after;
                    let mut end = pos;
                    if end > start && data[end - 1] == b'\n' {
                        end -= 1;
                    }
                    if end > start && data[end - 1] == b'\r' {
                        end -= 1;
                    }
                    return Ok(end);
                }
            }
        }
    }
    Err(invalid())
}
