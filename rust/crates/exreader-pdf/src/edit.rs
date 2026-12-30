// SPDX-License-Identifier: MIT

//! Bounded, prefix-preserving PDF object store and incremental revision writer.
//!
//! This module parses classic cross-reference tables, cross-reference streams and
//! object streams for the PDF editing, form, XFA, OCG and signature APIs. Every
//! parsed value keeps its original byte span when it came from the top-level
//! input, so unchanged dictionary entries can be emitted verbatim in an appended
//! incremental revision.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use flate2::read::ZlibDecoder;

use crate::encoding::decode_pdf_text_string;

/// Maximum supported object number in the editing store.
pub(crate) const MAX_OBJECTS: u32 = 1_000_000;
const MAX_CACHED_OBJECTS: usize = 262_144;
/// Maximum object tree nesting.
const MAX_VALUE_DEPTH: usize = 128;
/// Maximum parsed values per object.
const MAX_VALUES_PER_OBJECT: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// A PDF object value with an optional verbatim byte span in the original input.
#[derive(Debug, Clone)]
pub(crate) struct PdfValue {
    pub(crate) kind: PdfKind,
    pub(crate) span: Option<Span>,
}

#[derive(Debug, Clone)]
pub(crate) enum PdfKind {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    String(Vec<u8>),
    Name(Vec<u8>),
    Array(Vec<PdfValue>),
    Dict(PdfDict),
    Ref(u32, u16),
    Stream(PdfStream),
}

#[derive(Debug, Clone)]
pub(crate) struct PdfStream {
    pub(crate) dict: PdfDict,
    /// Raw stream bytes as stored in the file. A page can reference
    /// the same content stream many times during validation and editing.
    pub(crate) data: Arc<Vec<u8>>,
}

type DictEntries = Vec<(Vec<u8>, PdfValue)>;

/// Page traversal and indirect-object resolution share the parsed dictionary.
/// An edit detaches only the affected dictionary, retaining entry order, duplicate
/// keys and source spans in the cached copy used by subsequent readers.
#[derive(Debug, Clone, Default)]
pub(crate) struct PdfDict {
    entries: Arc<DictEntries>,
}

impl PdfDict {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn entries(&self) -> &[(Vec<u8>, PdfValue)] {
        &self.entries
    }

    pub(crate) fn entries_mut(&mut self) -> &mut DictEntries {
        Arc::make_mut(&mut self.entries)
    }

    pub(crate) fn into_entries(self) -> DictEntries {
        Arc::unwrap_or_clone(self.entries)
    }

    pub(crate) fn get(&self, key: &[u8]) -> Option<&PdfValue> {
        self.entries
            .iter()
            .rev()
            .find(|(name, _)| name.as_slice() == key)
            .map(|(_, value)| value)
    }

    pub(crate) fn contains(&self, key: &[u8]) -> bool {
        self.get(key).is_some()
    }

    pub(crate) fn insert(&mut self, key: impl Into<Vec<u8>>, value: PdfValue) {
        let key = key.into();
        let entries = self.entries_mut();
        if let Some((_, existing)) = entries.iter_mut().rev().find(|(name, _)| name == &key) {
            *existing = value;
        } else {
            entries.push((key, value));
        }
    }

    pub(crate) fn remove(&mut self, key: &[u8]) {
        if self.contains(key) {
            self.entries_mut()
                .retain(|(name, _)| name.as_slice() != key);
        }
    }
}

impl PdfValue {
    pub(crate) fn new(kind: PdfKind) -> Self {
        Self { kind, span: None }
    }

    pub(crate) fn null() -> Self {
        Self::new(PdfKind::Null)
    }

    pub(crate) fn bool(value: bool) -> Self {
        Self::new(PdfKind::Bool(value))
    }

    pub(crate) fn int(value: i64) -> Self {
        Self::new(PdfKind::Int(value))
    }

    pub(crate) fn real(value: f64) -> Self {
        Self::new(PdfKind::Real(value))
    }

    pub(crate) fn string(bytes: impl Into<Vec<u8>>) -> Self {
        Self::new(PdfKind::String(bytes.into()))
    }

    pub(crate) fn name(bytes: impl Into<Vec<u8>>) -> Self {
        Self::new(PdfKind::Name(bytes.into()))
    }

    pub(crate) fn array(values: Vec<PdfValue>) -> Self {
        Self::new(PdfKind::Array(values))
    }

    pub(crate) fn dict(dict: PdfDict) -> Self {
        Self::new(PdfKind::Dict(dict))
    }

    pub(crate) fn reference(id: u32, generation: u16) -> Self {
        Self::new(PdfKind::Ref(id, generation))
    }

    pub(crate) fn as_dict(&self) -> Option<&PdfDict> {
        match &self.kind {
            PdfKind::Dict(dict) => Some(dict),
            PdfKind::Stream(stream) => Some(&stream.dict),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[PdfValue]> {
        match &self.kind {
            PdfKind::Array(items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn as_name(&self) -> Option<&[u8]> {
        match &self.kind {
            PdfKind::Name(name) => Some(name),
            _ => None,
        }
    }

    pub(crate) fn as_int(&self) -> Option<i64> {
        match &self.kind {
            PdfKind::Int(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn as_number(&self) -> Option<f64> {
        match &self.kind {
            PdfKind::Int(value) => Some(*value as f64),
            PdfKind::Real(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match &self.kind {
            PdfKind::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn as_string_bytes(&self) -> Option<&[u8]> {
        match &self.kind {
            PdfKind::String(bytes) => Some(bytes),
            _ => None,
        }
    }

    pub(crate) fn as_stream(&self) -> Option<&PdfStream> {
        match &self.kind {
            PdfKind::Stream(stream) => Some(stream),
            _ => None,
        }
    }

    pub(crate) fn into_dict(self) -> Option<PdfDict> {
        match self.kind {
            PdfKind::Dict(dict) => Some(dict),
            PdfKind::Stream(stream) => Some(stream.dict),
            _ => None,
        }
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(self.kind, PdfKind::Null)
    }

    pub(crate) fn is_ref(&self) -> bool {
        matches!(self.kind, PdfKind::Ref(_, _))
    }

    pub(crate) fn decode_text_string(&self) -> Result<String> {
        let bytes = self
            .as_string_bytes()
            .ok_or_else(|| Error::format("PDF string value expected"))?;
        decode_pdf_text_string(bytes)
    }
}

/// Encode a Rust string as UTF-16BE with a BOM, the canonical PDF text string form.
pub(crate) fn encode_pdf_text_string(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(&[0xfe, 0xff]);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_be_bytes());
    }
    out
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum XrefEntry {
    InUse { offset: usize, generation: u16 },
    Compressed { container: u32, index: u32 },
}

/// Parsed PDF document for bounded editing and structural inspection.
pub(crate) struct EditDocument<'a> {
    input: &'a [u8],
    entries: HashMap<u32, XrefEntry>,
    cache: HashMap<u32, PdfValue>,
    trailer: PdfDict,
    startxref: usize,
    next_object: u32,
    header_version: (u8, u8),
    parsing_stack: Vec<u32>,
    object_stream: Option<(u32, ObjectStream)>,
    indexed_duplicates: bool,
    invalid_member: bool,
}

impl<'a> EditDocument<'a> {
    pub(crate) fn open(input: &'a [u8]) -> Result<Self> {
        if input.is_empty() {
            return Err(Error::argument("Invalid PDF document bytes"));
        }
        if input.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("Input exceeds 128 MiB"));
        }
        let version = parse_header_version(input)?;
        let startxref = find_startxref(input, input.len())?;
        let mut entries = HashMap::new();
        let mut trailer = PdfDict::new();
        let mut next_object = 1u32;
        let mut visited = HashSet::new();
        let mut current = Some(startxref);
        let mut depth = 0usize;

        while let Some(offset) = current {
            if depth >= 256 {
                return Err(Error::limit("PDF cross-reference chain depth"));
            }
            depth += 1;
            if !visited.insert(offset) {
                return Err(Error::format("Cyclic PDF cross-reference chain"));
            }
            if offset >= input.len() {
                return Err(Error::format("PDF startxref points outside the file"));
            }
            let (section_trailer, prev, max_id) =
                parse_xref_section(input, offset, &mut entries, input.len())?;
            if section_trailer
                .get(b"Size")
                .and_then(PdfValue::as_int)
                .is_some_and(|n| n <= i64::from(max_id))
            {
                return Err(Error::format(
                    "PDF trailer Size is smaller than its object range",
                ));
            }
            next_object = next_object.max(max_id.saturating_add(1));
            if let Some(size) = section_trailer.get(b"Size").and_then(PdfValue::as_int)
                && size > 0
                && size <= i64::from(MAX_OBJECTS)
            {
                next_object = next_object.max(size as u32);
            }
            for (key, value) in section_trailer.into_entries().into_iter().rev() {
                if !trailer.contains(&key) {
                    trailer.entries_mut().push((key, value));
                }
            }
            current = prev;
        }
        if next_object > MAX_OBJECTS {
            return Err(Error::limit(
                "PDF object count exceeds implementation limit",
            ));
        }
        let doc = Self {
            input,
            entries,
            cache: HashMap::new(),
            trailer,
            startxref,
            next_object,
            header_version: version,
            parsing_stack: Vec::new(),
            object_stream: None,
            indexed_duplicates: false,
            invalid_member: false,
        };
        Ok(doc)
    }

    /// Only reader preflight has an authoritative xref for choosing
    /// between duplicate object numbers. Editing stays strict.
    pub(crate) fn open_reader(input: &'a [u8]) -> Result<Self> {
        Ok(Self {
            indexed_duplicates: true,
            ..Self::open(input)?
        })
    }

    /// Open the document for a raw (unauthenticated) API, rejecting encryption.
    pub(crate) fn open_unencrypted(input: &'a [u8]) -> Result<Self> {
        let doc = Self::open(input)?;
        if doc.is_encrypted() {
            return Err(Error::format(
                "Encrypted PDF requires an authenticated document snapshot",
            ));
        }
        Ok(doc)
    }

    pub(crate) fn is_encrypted(&self) -> bool {
        self.trailer
            .get(b"Encrypt")
            .is_some_and(|value| !value.is_null())
    }

    pub(crate) fn input(&self) -> &'a [u8] {
        self.input
    }

    pub(crate) fn trailer(&self) -> &PdfDict {
        &self.trailer
    }

    /// Reuse the validated cross-reference index between reader preflight
    /// and page-tree validation. Release streams from the contents check.
    /// A large index gets a fresh object budget for the second traversal.
    pub(crate) fn finish_preflight(&mut self) {
        self.object_stream = None;
        if self.entries.len() > MAX_CACHED_OBJECTS {
            self.cache.clear();
        } else {
            self.cache
                .retain(|_, value| matches!(value.kind, PdfKind::Dict(_)));
        }
    }

    /// A broken member selected by an intact xref is a content error.
    /// Scanning the stream instead could pick a stale copy of the object.
    pub(crate) fn invalid_compressed_member(&self) -> bool {
        self.invalid_member
    }

    pub(crate) fn startxref(&self) -> usize {
        self.startxref
    }

    pub(crate) fn header_version(&self) -> (u8, u8) {
        self.header_version
    }

    pub(crate) fn catalog_raw(&self) -> Option<&PdfValue> {
        self.trailer.get(b"Root")
    }

    pub(crate) fn compressed_root(&self) -> bool {
        self.catalog_raw()
            .and_then(Self::reference_id)
            .is_some_and(|(id, _)| {
                matches!(self.entries.get(&id), Some(XrefEntry::Compressed { .. }))
            })
    }

    pub(crate) fn validate_root(&self) -> Result<()> {
        let (id, generation) = self
            .catalog_raw()
            .and_then(Self::reference_id)
            .ok_or_else(|| Error::format("Missing indirect PDF Root"))?;
        match self.entries.get(&id) {
            Some(XrefEntry::InUse { generation: g, .. }) if *g == generation => Ok(()),
            Some(XrefEntry::Compressed { container, .. })
                if generation == 0
                    && matches!(self.entries.get(container), Some(XrefEntry::InUse { .. })) =>
            {
                Ok(())
            }
            _ => Err(Error::format("Invalid PDF Root reference")),
        }
    }
    pub(crate) fn catalog(&mut self) -> Result<PdfValue> {
        let root = self
            .trailer
            .get(b"Root")
            .cloned()
            .ok_or_else(|| Error::format("PDF trailer lacks Root"))?;
        self.resolve(&root)
    }

    pub(crate) fn info(&mut self) -> Result<Option<PdfValue>> {
        let Some(raw) = self.trailer.get(b"Info").cloned() else {
            return Ok(None);
        };
        let value = self.resolve(&raw)?;
        if value.is_null() {
            Ok(None)
        } else {
            Ok(Some(value))
        }
    }

    pub(crate) fn reference_id(value: &PdfValue) -> Option<(u32, u16)> {
        match value.kind {
            PdfKind::Ref(id, generation) => Some((id, generation)),
            _ => None,
        }
    }

    pub(crate) fn resolve(&mut self, value: &PdfValue) -> Result<PdfValue> {
        let mut current = value.clone();
        let mut hops = 0usize;
        while let PdfKind::Ref(id, generation) = current.kind {
            hops += 1;
            if hops > 64 {
                return Err(Error::limit("Cyclic PDF object reference"));
            }
            let _ = generation;
            current = self.object(id)?;
        }
        Ok(current)
    }

    pub(crate) fn object(&mut self, id: u32) -> Result<PdfValue> {
        if let Some(value) = self.cache.get(&id) {
            return Ok(value.clone());
        }
        if self.parsing_stack.contains(&id) {
            return Err(Error::limit("Cyclic PDF object reference"));
        }
        if self.parsing_stack.len() >= 64 {
            return Err(Error::limit("PDF object nesting exceeds 64"));
        }
        let entry = self
            .entries
            .get(&id)
            .copied()
            .ok_or_else(|| Error::format(format!("Missing PDF object {id}")))?;
        self.parsing_stack.push(id);
        let result = match entry {
            XrefEntry::InUse { offset, .. } => self.parse_indirect_at(offset, Some(id)),
            // A missing, compressed or self-referencing container means the
            // xref itself is broken. The reader can still rebuild the index.
            XrefEntry::Compressed { container, .. }
                if !matches!(self.entries.get(&container), Some(XrefEntry::InUse { .. })) =>
            {
                Err(Error::format("Invalid PDF object stream reference"))
            }
            XrefEntry::Compressed { container, index } => {
                let value = self.parse_compressed_object(container, index, id);
                self.invalid_member |= value.is_err();
                value
            }
        };
        self.parsing_stack.pop();
        let value = result?;
        if self.cache.len() > MAX_CACHED_OBJECTS {
            return Err(Error::limit("PDF object cache limit"));
        }
        self.cache.insert(id, value.clone());
        Ok(value)
    }

    // Direct arrays belong to the dictionary. Validation can inspect them
    // without duplicating every coordinate or every child reference.
    pub(crate) fn resolved<'v>(&mut self, value: &'v PdfValue) -> Result<Cow<'v, PdfValue>> {
        if value.is_ref() {
            self.resolve(value).map(Cow::Owned)
        } else {
            Ok(Cow::Borrowed(value))
        }
    }

    pub(crate) fn dict_value<'v>(
        &mut self,
        dict: &'v PdfDict,
        key: &[u8],
    ) -> Result<Option<Cow<'v, PdfValue>>> {
        let Some(raw) = dict.get(key) else {
            return Ok(None);
        };
        let value = self.resolved(raw)?;
        Ok((!value.is_null()).then_some(value))
    }

    pub(crate) fn dict_get(&mut self, dict: &PdfDict, key: &[u8]) -> Result<Option<PdfValue>> {
        Ok(self.dict_value(dict, key)?.map(Cow::into_owned))
    }

    #[allow(clippy::unused_self)]
    pub(crate) fn stream_bytes(&mut self, value: &PdfValue) -> Result<Vec<u8>> {
        let stream = value
            .as_stream()
            .ok_or_else(|| Error::format("PDF stream expected"))?;
        if stream.data.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("PDF stream exceeds 128 MiB"));
        }
        decode_stream_data(&stream.dict, &stream.data)
    }

    /// Page dictionaries in page-tree order, including their indirect identities.
    pub(crate) fn pages(&mut self) -> Result<Vec<PageRef>> {
        let catalog = self.catalog()?;
        let pages_raw = catalog
            .as_dict()
            .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
            .get(b"Pages")
            .ok_or_else(|| Error::format("PDF catalog lacks Pages"))?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        self.walk_pages(pages_raw, 0, &mut seen, &mut out)?;
        if out.is_empty() {
            return Err(Error::format("PDF has no pages"));
        }
        if out.len() > Limits::MAX_PAGES {
            return Err(Error::limit("Fixed document exceeds 10000 pages"));
        }
        Ok(out)
    }

    fn walk_pages(
        &mut self,
        raw: &PdfValue,
        depth: usize,
        seen: &mut HashSet<u32>,
        out: &mut Vec<PageRef>,
    ) -> Result<()> {
        if depth >= 64 {
            return Err(Error::limit("PDF page tree depth"));
        }
        let identity = Self::reference_id(raw);
        if let Some((id, _generation)) = identity
            && !seen.insert(id)
        {
            return Err(Error::format("Repeated or cyclic PDF page tree node"));
        }
        let resolved = self.resolve(raw)?;
        let dict = resolved
            .into_dict()
            .ok_or_else(|| Error::format("PDF page tree node is not a dictionary"))?;
        let ty = self.dict_value(&dict, b"Type")?;
        let ty = ty.as_deref().and_then(PdfValue::as_name);
        let kids_raw = dict.get(b"Kids");
        if ty == Some(b"Page") || (ty.is_none() && kids_raw.is_none()) {
            let (id, generation) =
                identity.ok_or_else(|| Error::format("Direct PDF page object is unsupported"))?;
            out.push(PageRef {
                id,
                generation,
                dict,
            });
            return Ok(());
        }
        if let Some(kids_raw) = kids_raw {
            let kids = self.resolved(kids_raw)?;
            let kids = kids
                .as_array()
                .ok_or_else(|| Error::format("PDF Pages Kids is not an array"))?;
            if kids.len() > Limits::MAX_PAGES {
                return Err(Error::limit("PDF page tree exceeds page limit"));
            }
            for kid in kids {
                self.walk_pages(kid, depth + 1, seen, out)?;
            }
            return Ok(());
        }
        Err(Error::format("PDF page tree node lacks Kids"))
    }

    /// Return the raw annotation array elements on a page.
    pub(crate) fn check_annotation_objects(
        &mut self,
        page: usize,
        control: Option<&exreader_core::error::Control<'_>>,
    ) -> Result<()> {
        let pages = self.pages()?;
        let page = pages
            .get(page)
            .ok_or_else(|| Error::format("Invalid PDF annotation page"))?;
        for value in self.page_annotations_raw(page)? {
            exreader_core::error::check_cancelled(control)?;
            if let Some((id, _)) = Self::reference_id(&value)
                && self.entries.contains_key(&id)
            {
                self.object(id)?;
            }
        }
        Ok(())
    }

    pub(crate) fn page_annotations_raw(&mut self, page: &PageRef) -> Result<Vec<PdfValue>> {
        let Some(raw) = page.dict.get(b"Annots").cloned() else {
            return Ok(Vec::new());
        };
        let resolved = self.resolve(&raw)?;
        if resolved.is_null() {
            return Ok(Vec::new());
        }
        let items = resolved
            .as_array()
            .ok_or_else(|| Error::format("PDF page Annots is not an array"))?
            .to_vec();
        if items.len() > Limits::MAX_ANNOTATIONS {
            return Err(Error::limit("PDF page exceeds 4096 annotations"));
        }
        Ok(items)
    }

    fn parse_indirect_at(&mut self, offset: usize, expected_id: Option<u32>) -> Result<PdfValue> {
        let mut parser = Parser::new(self.input, offset, Some(0));
        parser.skip_ws();
        let id = parser.parse_unsigned()?;
        if id > u64::from(MAX_OBJECTS) {
            return Err(Error::limit("PDF object number exceeds limit"));
        }
        let generation = parser.parse_unsigned()?;
        u16::try_from(generation)
            .map_err(|_| Error::format("PDF generation number exceeds limit"))?;
        parser.expect_keyword(b"obj")?;
        if let Some(expected) = expected_id
            && (expected != id as u32
                || !matches!(self.entries.get(&expected),Some(XrefEntry::InUse{generation:g,..}) if u64::from(*g)==generation))
        {
            return Err(Error::format("PDF object identity mismatch"));
        }
        parser.skip_ws();
        let value = parser.parse_value(0)?;
        let parsed_span = value.span;
        let value = match value.kind {
            PdfKind::Dict(dict) => {
                let saved = parser.pos;
                parser.skip_ws();
                if parser.consume_keyword(b"stream") {
                    parser.consume_stream_eol()?;
                    let data_start = parser.pos;
                    let length = match dict.get(b"Length") {
                        Some(PdfValue {
                            kind: PdfKind::Int(len),
                            ..
                        }) if *len >= 0 => *len as usize,
                        Some(PdfValue {
                            kind: PdfKind::Ref(len_id, _),
                            ..
                        }) => {
                            let len_value = self.object(*len_id)?;
                            match len_value.kind {
                                PdfKind::Int(len) if len >= 0 => len as usize,
                                _ => return Err(Error::format("Invalid PDF stream Length")),
                            }
                        }
                        Some(_) => return Err(Error::format("Invalid PDF stream Length")),
                        None => return Err(Error::format("PDF stream lacks Length")),
                    };
                    let data_end = data_start
                        .checked_add(length)
                        .ok_or_else(|| Error::limit("PDF stream length overflow"))?;
                    if data_end > self.input.len() {
                        return Err(Error::format("PDF stream extends beyond input"));
                    }
                    let data = self.input[data_start..data_end].to_vec();
                    parser.pos = data_end;
                    // Allow the conventional EOL before endstream.
                    let mut cursor = parser.pos;
                    while cursor < self.input.len()
                        && matches!(self.input[cursor], b'\r' | b'\n' | b' ' | b'\t')
                    {
                        cursor += 1;
                    }
                    if !self.input[cursor..].starts_with(b"endstream")
                        && !self.input[data_end..].starts_with(b"endstream")
                    {
                        return Err(Error::format("PDF stream lacks endstream"));
                    }
                    let mut value = PdfValue::new(PdfKind::Stream(PdfStream {
                        dict,
                        data: Arc::new(data),
                    }));
                    value.span = None;
                    return Ok(value);
                }
                parser.pos = saved;
                let mut value = PdfValue::new(PdfKind::Dict(dict));
                value.span = parsed_span;
                value
            }
            other => {
                let mut value = PdfValue::new(other);
                value.span = parsed_span;
                value
            }
        };
        parser.skip_ws();
        parser.consume_keyword(b"endobj");
        let _ = generation;
        Ok(value)
    }

    fn parse_compressed_object(
        &mut self,
        container: u32,
        index: u32,
        expected_id: u32,
    ) -> Result<PdfValue> {
        if let Some((owner, stream)) = &self.object_stream
            && *owner == container
        {
            return stream.object(index, expected_id);
        }
        self.object_stream = None;
        let container_value = self.object(container)?;
        if let Some(target) = container_value
            .as_stream()
            .and_then(|s| s.dict.get(b"Extends"))
            && self.resolve(target)?.as_stream().is_none()
        {
            return Err(Error::format("PDF object stream Extends is not a stream"));
        }
        let active = self
            .indexed_duplicates
            .then_some((&self.entries, container));
        let stream = ObjectStream::decode(&container_value, active)?;
        let value = stream.object(index, expected_id)?;
        // Keep at most the current small container during page-tree walks.
        // Parsing a member must not parse unreferenced sibling objects.
        if stream.cacheable() {
            self.object_stream = Some((container, stream));
        }
        Ok(value)
    }
}

pub(crate) struct ObjectStream {
    decoded: Vec<u8>,
    entries: Vec<(u32, usize)>,
}

impl ObjectStream {
    fn cacheable(&self) -> bool {
        self.decoded.capacity() + self.entries.capacity() * size_of::<(u32, usize)>() <= 1024 * 1024
    }

    pub(crate) fn decode(
        container_value: &PdfValue,
        active: Option<(&HashMap<u32, XrefEntry>, u32)>,
    ) -> Result<Self> {
        let stream = container_value
            .as_stream()
            .filter(|s| s.dict.get(b"Type").and_then(PdfValue::as_name) == Some(b"ObjStm"))
            .ok_or_else(|| Error::format("Invalid PDF object stream container"))?;
        let dict = &stream.dict;
        let decoded = decode_stream_data(dict, &stream.data)?;
        let count = dict
            .get(b"N")
            .and_then(PdfValue::as_int)
            .ok_or_else(|| Error::format("PDF object stream lacks N"))?;
        let first = dict
            .get(b"First")
            .and_then(PdfValue::as_int)
            .ok_or_else(|| Error::format("PDF object stream lacks First"))?;
        if !(1..=1_000_000).contains(&count) || first < 0 || first as usize > decoded.len() {
            return Err(Error::format("Invalid PDF object stream header"));
        }
        let count = count as usize;
        let first = first as usize;
        if count > first / 3 {
            return Err(Error::format("Impossible PDF object stream count"));
        }
        let mut parser = Parser::new(&decoded[..first], 0, None);
        let mut seen = HashSet::new();
        let mut entries: Vec<(u32, usize)> = Vec::with_capacity(count);
        for slot in 0..count {
            let id = parser.parse_unsigned()?;
            let offset = parser.parse_unsigned()?;
            if id == 0 || id >= u64::from(MAX_OBJECTS) || offset >= (decoded.len() - first) as u64 {
                return Err(Error::format("Invalid PDF object stream index"));
            }
            let start = first + offset as usize;
            if entries.last().is_some_and(|&(_, prev)| start <= prev) {
                return Err(Error::format("Invalid PDF object stream offset"));
            }
            let id = id as u32;
            if !seen.insert(id) {
                // A stale copy is harmless only if the type-2 xref names
                // this container and either this slot or a matching earlier one.
                let selected = active.is_some_and(|(map, owner)| {
                    matches!(map.get(&id), Some(&XrefEntry::Compressed { container, index })
                        if container == owner && (index as usize == slot
                            || entries.get(index as usize).is_some_and(|entry| entry.0 == id)))
                });
                if !selected {
                    return Err(Error::format("Duplicate PDF object stream entry"));
                }
            }
            entries.push((id, start));
        }
        parser.skip_ws();
        if parser.pos != first {
            return Err(Error::format("Unexpected data in PDF object stream header"));
        }
        Ok(Self { decoded, entries })
    }

    pub(crate) fn object(&self, index: u32, expected_id: u32) -> Result<PdfValue> {
        let position = index as usize;
        let (id, start) = self
            .entries
            .get(position)
            .copied()
            .ok_or_else(|| Error::format("PDF compressed object index out of range"))?;
        if id != expected_id {
            return Err(Error::format("PDF object stream identity mismatch"));
        }
        let end = self
            .entries
            .get(position + 1)
            .map_or(self.decoded.len(), |&(_, pos)| pos);
        let mut parser = Parser::new(&self.decoded[..end], start, None);
        let value = parser.parse_value(0)?;
        parser.skip_ws();
        if parser.pos != end || value.is_ref() {
            return Err(Error::format("Invalid PDF compressed object"));
        }
        Ok(value)
    }
}

/// A page dictionary and its indirect object identity.
#[derive(Debug, Clone)]
pub(crate) struct PageRef {
    pub(crate) id: u32,
    pub(crate) generation: u16,
    pub(crate) dict: PdfDict,
}

pub(crate) fn parse_header_version(input: &[u8]) -> Result<(u8, u8)> {
    let window = &input[..input.len().min(1024)];
    let position = window
        .windows(5)
        .position(|w| w == b"%PDF-")
        .ok_or_else(|| Error::format("Invalid PDF header"))?;
    let major = input.get(position + 5).copied().unwrap_or(b'1');
    let dot = input.get(position + 6).copied().unwrap_or(b'.');
    let minor = input.get(position + 7).copied().unwrap_or(b'4');
    if dot != b'.' || !matches!((major, minor), (b'1', b'0'..=b'7') | (b'2', b'0')) {
        return Err(Error::format("Invalid PDF header version"));
    }
    Ok((major - b'0', minor - b'0'))
}

pub(crate) fn find_startxref(input: &[u8], size: usize) -> Result<usize> {
    let search_start = input.len().saturating_sub(2048);
    let tail = &input[search_start..];
    let Some(relative) = tail.windows(9).rposition(|w| w == b"startxref") else {
        return Err(Error::format("PDF lacks startxref"));
    };
    let mut position = search_start + relative + 9;
    while position < input.len() && input[position].is_ascii_whitespace() {
        position += 1;
    }
    let start = position;
    while position < input.len() && input[position].is_ascii_digit() {
        position += 1;
    }
    if position == start {
        return Err(Error::format("Invalid PDF startxref"));
    }
    if !input[position..].trim_ascii_start().starts_with(b"%%EOF") {
        return Err(Error::format("PDF lacks EOF marker"));
    }
    let text = std::str::from_utf8(&input[start..position])
        .map_err(|_| Error::format("Invalid PDF startxref"))?;
    let offset = text
        .parse::<usize>()
        .map_err(|_| Error::format("Invalid PDF startxref"))?;
    if offset >= size {
        return Err(Error::format("PDF startxref points outside the file"));
    }
    Ok(offset)
}

pub(crate) fn parse_xref_section(
    input: &[u8],
    offset: usize,
    entries: &mut HashMap<u32, XrefEntry>,
    file_len: usize,
) -> Result<(PdfDict, Option<usize>, u32)> {
    let mut parser = Parser::new(input, offset, Some(0));
    parser.skip_ws();
    if parser.consume_keyword(b"xref") {
        let mut max_id = 0u32;
        loop {
            parser.skip_ws();
            if parser.consume_keyword(b"trailer") {
                break;
            }
            let first = parser.parse_unsigned()?;
            let count = parser.parse_unsigned()?;
            if first > u64::from(MAX_OBJECTS) || count > u64::from(MAX_OBJECTS) {
                return Err(Error::limit("PDF xref subsection exceeds object limit"));
            }
            for i in 0..count {
                let obj_offset = parser.parse_unsigned()?;
                let generation = parser.parse_unsigned()?;
                parser.skip_ws();
                let kind = parser.next_byte()?;
                if kind != b'n' && kind != b'f' {
                    return Err(Error::format("Invalid PDF xref entry type"));
                }
                let id = first + i;
                if id > u64::from(MAX_OBJECTS) {
                    return Err(Error::limit("PDF xref object number exceeds limit"));
                }
                if kind == b'n' {
                    if obj_offset >= file_len as u64 {
                        return Err(Error::format("PDF xref offset outside file"));
                    }
                    u16::try_from(generation)
                        .map_err(|_| Error::format("Invalid PDF generation number"))?;
                    entries.entry(id as u32).or_insert(XrefEntry::InUse {
                        offset: obj_offset as usize,
                        generation: generation as u16,
                    });
                    max_id = max_id.max(id as u32);
                }
            }
        }
        parser.skip_ws();
        let trailer_value = parser.parse_value(0)?;
        let trailer = trailer_value
            .into_dict()
            .ok_or_else(|| Error::format("PDF trailer is not a dictionary"))?;
        if let Some(stm_offset) = trailer.get(b"XRefStm").and_then(PdfValue::as_int)
            && stm_offset >= 0
            && input.len() == file_len
            && (stm_offset as usize) < input.len()
        {
            let mut hybrid_entries = HashMap::new();
            let (_, _, hybrid_max) =
                parse_xref_stream(input, stm_offset as usize, &mut hybrid_entries, file_len)?;
            max_id = max_id.max(hybrid_max);
            for (id, entry) in hybrid_entries {
                entries.entry(id).or_insert(entry);
            }
        }
        let prev = trailer
            .get(b"Prev")
            .and_then(PdfValue::as_int)
            .and_then(|value| usize::try_from(value).ok());
        return Ok((trailer, prev, max_id));
    }
    parse_xref_stream(input, offset, entries, file_len)
}

pub(crate) fn parse_xref_stream(
    input: &[u8],
    offset: usize,
    entries: &mut HashMap<u32, XrefEntry>,
    file_len: usize,
) -> Result<(PdfDict, Option<usize>, u32)> {
    let mut parser = Parser::new(input, offset, Some(0));
    parser.skip_ws();
    let _id = parser.parse_unsigned()?;
    let _generation = parser.parse_unsigned()?;
    parser.expect_keyword(b"obj")?;
    parser.skip_ws();
    let dict_value = parser.parse_value(0)?;
    let dict = dict_value
        .into_dict()
        .ok_or_else(|| Error::format("PDF xref stream object is not a dictionary"))?;
    parser.skip_ws();
    parser.expect_keyword(b"stream")?;
    parser.consume_stream_eol()?;
    let data_start = parser.pos;
    let length = dict
        .get(b"Length")
        .and_then(PdfValue::as_int)
        .and_then(|len| usize::try_from(len).ok())
        .ok_or_else(|| Error::format("PDF xref stream lacks Length"))?;
    let data_end = data_start
        .checked_add(length)
        .ok_or_else(|| Error::limit("PDF xref stream length overflow"))?;
    if data_end > input.len() {
        return Err(Error::format("PDF xref stream extends beyond input"));
    }
    let raw = &input[data_start..data_end];
    let decoded = decode_stream_data(&dict, raw)?;
    if dict.contains(b"XRefStm") || dict.get(b"DecodeParms").is_some_and(PdfValue::is_ref) {
        return Err(Error::format("Invalid xref stream dictionary"));
    }
    let widths_value = dict
        .get(b"W")
        .cloned()
        .ok_or_else(|| Error::format("PDF xref stream lacks W"))?;
    let widths = widths_value
        .as_array()
        .ok_or_else(|| Error::format("PDF xref stream W is not an array"))?;
    if widths.len() != 3 {
        return Err(Error::format("PDF xref stream W must have three entries"));
    }
    let mut w = [0usize; 3];
    for (index, item) in widths.iter().enumerate() {
        let value = item
            .as_int()
            .ok_or_else(|| Error::format("PDF xref stream W entry is not an integer"))?;
        if !(0..=8).contains(&value) {
            return Err(Error::format("PDF xref stream field width out of range"));
        }
        w[index] = value as usize;
    }
    let row_size = w[0] + w[1] + w[2];
    if row_size == 0 {
        return Err(Error::format("PDF xref stream has zero row width"));
    }
    let size = dict
        .get(b"Size")
        .and_then(PdfValue::as_int)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| Error::format("PDF xref stream lacks Size"))?;
    let index_ranges: Vec<(usize, usize)> = if let Some(index_value) = dict.get(b"Index").cloned() {
        let index_array = index_value
            .as_array()
            .ok_or_else(|| Error::format("PDF xref stream Index is not an array"))?;
        if index_array.is_empty() || index_array.len() % 2 != 0 {
            return Err(Error::format("PDF xref stream Index must have pairs"));
        }
        let mut ranges = Vec::new();
        for pair in index_array.as_chunks::<2>().0 {
            let first = pair[0]
                .as_int()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| Error::format("Invalid PDF xref Index"))?;
            let count = pair[1]
                .as_int()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| Error::format("Invalid PDF xref Index"))?;
            ranges.push((first, count));
        }
        ranges
    } else {
        vec![(0, size)]
    };
    let mut cursor = 0usize;
    let mut max_id = 0u32;
    let mut previous_end = 0;
    for (first, count) in index_ranges {
        if first < previous_end || first.checked_add(count).is_none_or(|end| end > size) {
            return Err(Error::format("Overlapping or out-of-bounds PDF xref Index"));
        }
        previous_end = first + count;
        for index in 0..count {
            if cursor + row_size > decoded.len() {
                return Err(Error::format("PDF xref stream is truncated"));
            }
            let row = &decoded[cursor..cursor + row_size];
            cursor += row_size;
            let ty = if w[0] == 0 {
                1u64
            } else {
                read_be_uint(&row[..w[0]])
            };
            let field2 = read_be_uint(&row[w[0]..w[0] + w[1]]);
            let field3 = read_be_uint(&row[w[0] + w[1]..]);
            let id = first + index;
            if id > MAX_OBJECTS as usize {
                return Err(Error::limit("PDF xref object number exceeds limit"));
            }
            match ty {
                0 => {}
                1 => {
                    if field2 >= file_len as u64 && field2 != 0 {
                        return Err(Error::format("PDF xref stream offset outside file"));
                    }
                    u16::try_from(field3)
                        .map_err(|_| Error::format("Invalid PDF generation number"))?;
                    entries.entry(id as u32).or_insert(XrefEntry::InUse {
                        offset: field2 as usize,
                        generation: field3 as u16,
                    });
                    max_id = max_id.max(id as u32);
                }
                2 => {
                    entries.entry(id as u32).or_insert(XrefEntry::Compressed {
                        container: u32::try_from(field2)
                            .map_err(|_| Error::format("Invalid object stream number"))?,
                        index: u32::try_from(field3)
                            .map_err(|_| Error::format("Invalid object stream index"))?,
                    });
                    max_id = max_id.max(id as u32);
                }
                _ => return Err(Error::format("Invalid PDF xref stream entry type")),
            }
        }
    }
    if cursor != decoded.len() {
        return Err(Error::format("Invalid PDF xref stream size"));
    }
    let prev = dict
        .get(b"Prev")
        .and_then(PdfValue::as_int)
        .and_then(|value| usize::try_from(value).ok());
    Ok((dict, prev, max_id))
}

fn read_be_uint(bytes: &[u8]) -> u64 {
    let mut value = 0u64;
    for &byte in bytes {
        value = (value << 8) | u64::from(byte);
    }
    value
}

/// Decode a PDF stream's filter chain, including Flate/LZW predictors.
pub(crate) fn decode_stream_data(dict: &PdfDict, raw: &[u8]) -> Result<Vec<u8>> {
    let filters = collect_filters(dict.get(b"Filter"))?;
    let parms = collect_filter_params(dict.get(b"DecodeParms"), filters.len())?;
    let mut data = raw.to_vec();
    for (index, filter) in filters.iter().enumerate() {
        let parm = parms.get(index).and_then(Option::as_ref);
        data = match filter.as_slice() {
            b"FlateDecode" | b"Fl" => decode_flate(&data)?,
            b"ASCIIHexDecode" | b"AHx" => decode_ascii_hex(&data)?,
            b"ASCII85Decode" | b"A85" => decode_ascii85(&data)?,
            b"RunLengthDecode" | b"RL" => decode_run_length(&data)?,
            b"LZWDecode" | b"LZW" => decode_lzw(&data, parm)?,
            b"Identity" => data,
            other => {
                return Err(Error::unsupported(format!(
                    "Unsupported PDF stream filter {}",
                    String::from_utf8_lossy(other)
                )));
            }
        };
        if matches!(
            filter.as_slice(),
            b"FlateDecode" | b"Fl" | b"LZWDecode" | b"LZW"
        ) && let Some(parm) = parm
        {
            data = crate::predictor::undo(
                data,
                |key, default| match parm.get(key) {
                    None => Ok(default),
                    Some(v) => v
                        .as_int()
                        .ok_or_else(|| Error::format("Invalid PDF predictor parameter")),
                },
                None,
            )?;
        }
    }
    Ok(data)
}

fn collect_filters(value: Option<&PdfValue>) -> Result<Vec<Vec<u8>>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    match &value.kind {
        PdfKind::Null => {}
        PdfKind::Name(name) => out.push(name.clone()),
        PdfKind::Array(items) => {
            for item in items {
                let name = item
                    .as_name()
                    .ok_or_else(|| Error::format("PDF stream Filter array contains a non-name"))?;
                out.push(name.to_vec());
            }
        }
        _ => return Err(Error::format("PDF stream Filter is not a name or array")),
    }
    if out.len() > 32 {
        return Err(Error::limit("PDF stream filter depth limit"));
    }
    Ok(out)
}

fn collect_filter_params(value: Option<&PdfValue>, filters: usize) -> Result<Vec<Option<PdfDict>>> {
    let Some(value) = value else {
        return Ok(vec![None; filters]);
    };
    let mut out = Vec::new();
    match &value.kind {
        PdfKind::Null => {
            out.resize(filters, None);
        }
        PdfKind::Dict(dict) => {
            out.push(Some(dict.clone()));
        }
        PdfKind::Array(items) => {
            for item in items {
                match &item.kind {
                    PdfKind::Null => out.push(None),
                    PdfKind::Dict(dict) => out.push(Some(dict.clone())),
                    _ => return Err(Error::format("PDF DecodeParms entry is not a dictionary")),
                }
            }
        }
        _ => {
            return Err(Error::format(
                "PDF DecodeParms is not a dictionary or array",
            ));
        }
    }
    out.resize(filters, None);
    Ok(out)
}

fn decode_flate(data: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::new();
    let limit = data
        .len()
        .saturating_mul(256)
        .clamp(1024 * 1024, 256 * 1024 * 1024);
    decoder
        .by_ref()
        .take((limit + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|_| Error::format("Invalid FlateDecode stream"))?;
    if out.len() > limit {
        return Err(Error::limit("Decoded PDF stream exceeds expansion limit"));
    }
    Ok(out)
}

fn decode_ascii_hex(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut high: Option<u8> = None;
    for &byte in data {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'>' {
            break;
        }
        let digit = hex_digit(byte).ok_or_else(|| Error::format("Invalid ASCIIHexDecode data"))?;
        if let Some(hi) = high.take() {
            out.push((hi << 4) | digit);
        } else {
            high = Some(digit);
        }
    }
    if let Some(hi) = high {
        out.push(hi << 4);
    }
    Ok(out)
}

fn decode_ascii85(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut group = [0u8; 5];
    let mut count = 0usize;
    let mut index = 0usize;
    while index < data.len() {
        let byte = data[index];
        index += 1;
        if byte == b'~' {
            break;
        }
        if byte == b'z' {
            if count != 0 {
                return Err(Error::format("Invalid ASCII85Decode z inside group"));
            }
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&byte) {
            if byte.is_ascii_whitespace() {
                continue;
            }
            return Err(Error::format("Invalid ASCII85Decode digit"));
        }
        group[count] = byte - b'!';
        count += 1;
        if count == 5 {
            let mut value = 0u64;
            for &digit in &group {
                value = value
                    .checked_mul(85)
                    .and_then(|v| v.checked_add(u64::from(digit)))
                    .ok_or_else(|| Error::format("ASCII85Decode overflow"))?;
            }
            if value > u64::from(u32::MAX) {
                return Err(Error::format("ASCII85Decode group overflow"));
            }
            out.extend_from_slice(&(value as u32).to_be_bytes());
            count = 0;
        }
    }
    if count == 1 {
        return Err(Error::format("Invalid ASCII85Decode final group"));
    }
    if count > 1 {
        for slot in &mut group[count..] {
            *slot = 84;
        }
        let mut value = 0u64;
        for &digit in &group {
            value = value * 85 + u64::from(digit);
        }
        if value > u64::from(u32::MAX) {
            return Err(Error::format("ASCII85Decode group overflow"));
        }
        let bytes = (value as u32).to_be_bytes();
        out.extend_from_slice(&bytes[..count - 1]);
    }
    Ok(out)
}

fn decode_run_length(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < data.len() {
        let length = data[index];
        index += 1;
        match length {
            128 => break,
            0..=127 => {
                let count = usize::from(length) + 1;
                if index + count > data.len() {
                    return Err(Error::format("Truncated RunLengthDecode stream"));
                }
                out.extend_from_slice(&data[index..index + count]);
                index += count;
            }
            _ => {
                let count = 257usize - usize::from(length);
                let byte = *data
                    .get(index)
                    .ok_or_else(|| Error::format("Truncated RunLengthDecode repeat"))?;
                index += 1;
                if out.len() + count > 256 * 1024 * 1024 {
                    return Err(Error::limit("Decoded PDF stream exceeds expansion limit"));
                }
                out.extend(std::iter::repeat_n(byte, count));
            }
        }
        if out.len() > 256 * 1024 * 1024 {
            return Err(Error::limit("Decoded PDF stream exceeds expansion limit"));
        }
    }
    Ok(out)
}

fn decode_lzw(data: &[u8], parms: Option<&PdfDict>) -> Result<Vec<u8>> {
    let early = parms
        .and_then(|dict| dict.get(b"EarlyChange"))
        .and_then(PdfValue::as_int)
        .unwrap_or(1);
    let mut reader = BitReader::new(data);
    let mut table: Vec<Vec<u8>> = Vec::with_capacity(4096);
    let reset = |table: &mut Vec<Vec<u8>>| {
        table.clear();
        for byte in 0u8..=255 {
            table.push(vec![byte]);
        }
        table.push(Vec::new());
        table.push(Vec::new());
    };
    reset(&mut table);
    let mut code_size = 9usize;
    let mut previous: Option<Vec<u8>> = None;
    let mut out = Vec::new();
    while let Some(code) = reader.read(code_size) {
        if code == 256 {
            reset(&mut table);
            code_size = 9;
            previous = None;
            continue;
        }
        if code == 257 {
            break;
        }
        let entry = if let Some(entry) = table.get(code as usize) {
            if entry.is_empty() && code >= 258 {
                return Err(Error::format("Invalid LZWDecode code"));
            }
            entry.clone()
        } else if code as usize == table.len() {
            let mut value = previous
                .clone()
                .ok_or_else(|| Error::format("Invalid LZWDecode first code"))?;
            let first = *value
                .first()
                .ok_or_else(|| Error::format("Invalid LZWDecode empty previous"))?;
            value.push(first);
            value
        } else {
            return Err(Error::format("Invalid LZWDecode code"));
        };
        if out.len() + entry.len() > 256 * 1024 * 256 {
            return Err(Error::limit("Decoded PDF stream exceeds expansion limit"));
        }
        out.extend_from_slice(&entry);
        if table.len() < 4096
            && let Some(prev) = previous
            && code != 256
            && code != 257
        {
            let mut next = prev;
            next.push(entry[0]);
            table.push(next);
        }
        previous = Some(entry);
        let threshold = if early != 0 {
            table.len()
        } else {
            table.len() + 1
        };
        if threshold >= 512 && code_size == 9 {
            code_size = 10;
        }
        if threshold >= 1024 && code_size == 10 {
            code_size = 11;
        }
        if threshold >= 2048 && code_size == 11 {
            code_size = 12;
        }
    }
    Ok(out)
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn read(&mut self, count: usize) -> Option<u32> {
        if self.bit + count > self.data.len() * 8 {
            return None;
        }
        let mut value = 0u32;
        for _ in 0..count {
            let byte = self.data[self.bit / 8];
            let shift = 7 - (self.bit % 8);
            value = (value << 1) | u32::from((byte >> shift) & 1);
            self.bit += 1;
        }
        Some(value)
    }
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Serialize a value, preserving its original bytes when a span is available.
pub(crate) fn write_value(out: &mut Vec<u8>, value: &PdfValue, input: &[u8]) {
    // Re-encode nested strings as hex so arbitrary literals cannot
    // terminate a dictionary in an incremental revision. Preserve the
    // original scalar number spans to avoid rounding document coordinates.
    if let Some(span) = value.span
        && matches!(value.kind, PdfKind::Real(_) | PdfKind::Int(_))
        && span.end <= input.len()
        && span.start <= span.end
    {
        out.extend_from_slice(&input[span.start..span.end]);
        return;
    }
    match &value.kind {
        PdfKind::Null => out.extend_from_slice(b"null"),
        PdfKind::Bool(true) => out.extend_from_slice(b"true"),
        PdfKind::Bool(false) => out.extend_from_slice(b"false"),
        PdfKind::Int(value) => out.extend_from_slice(value.to_string().as_bytes()),
        PdfKind::Real(value) => out.extend_from_slice(format_pdf_real(*value).as_bytes()),
        PdfKind::String(bytes) => {
            out.push(b'<');
            for &byte in bytes {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[usize::from(byte >> 4)]);
                out.push(HEX[usize::from(byte & 0x0f)]);
            }
            out.push(b'>');
        }
        PdfKind::Name(name) => {
            out.push(b'/');
            for &byte in name {
                if byte <= 32
                    || byte >= 127
                    || matches!(
                        byte,
                        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%' | b'#'
                    )
                {
                    const HEX: &[u8; 16] = b"0123456789ABCDEF";
                    out.push(b'#');
                    out.push(HEX[usize::from(byte >> 4)]);
                    out.push(HEX[usize::from(byte & 0x0f)]);
                } else {
                    out.push(byte);
                }
            }
        }
        PdfKind::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b' ');
                }
                write_value(out, item, input);
            }
            out.push(b']');
        }
        PdfKind::Dict(dict) => write_dict(out, dict, input, &[]),
        PdfKind::Ref(id, generation) => {
            out.extend_from_slice(format!("{id} {generation} R").as_bytes());
        }
        PdfKind::Stream(stream) => {
            write_dict_with_length(out, &stream.dict, input, stream.data.len());
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(&stream.data);
            out.extend_from_slice(b"\nendstream");
        }
    }
}

/// Write a dictionary, skipping named keys and overriding `/Length` for streams.
pub(crate) fn write_dict(out: &mut Vec<u8>, dict: &PdfDict, input: &[u8], skip: &[&[u8]]) {
    out.extend_from_slice(b"<<");
    for (key, value) in dict.entries() {
        if skip.contains(&key.as_slice()) {
            continue;
        }
        out.push(b' ');
        write_name(out, key);
        out.push(b' ');
        write_value(out, value, input);
    }
    out.extend_from_slice(b" >>");
}

fn write_dict_with_length(out: &mut Vec<u8>, dict: &PdfDict, input: &[u8], length: usize) {
    out.extend_from_slice(b"<<");
    for (key, value) in dict.entries() {
        if key.as_slice() == b"Length" {
            continue;
        }
        out.push(b' ');
        write_name(out, key);
        out.push(b' ');
        write_value(out, value, input);
    }
    out.extend_from_slice(format!(" /Length {length} >>").as_bytes());
}

pub(crate) fn write_name(out: &mut Vec<u8>, name: &[u8]) {
    write_value(out, &PdfValue::name(name.to_vec()), &[]);
}

/// Format a PDF real number without exponent notation or trailing zeroes.
pub(crate) fn format_pdf_real(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_owned();
    }
    let rounded = (value * 1_000_000.0).round() / 1_000_000.0;
    let mut text = format!("{rounded:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" || text.is_empty() {
        "0".to_owned()
    } else {
        text
    }
}

/// Append-only PDF revision writer.
pub(crate) struct RevisionWriter<'a> {
    input: &'a [u8],
    body: Vec<u8>,
    objects: Vec<(u32, u16, usize)>,
    next_id: u32,
}

impl<'a> RevisionWriter<'a> {
    pub(crate) fn new(doc: &EditDocument<'a>) -> Self {
        Self {
            input: doc.input,
            body: Vec::new(),
            objects: Vec::new(),
            next_id: doc.next_object,
        }
    }

    pub(crate) fn reserve_id(&mut self) -> Result<u32> {
        if self.next_id >= MAX_OBJECTS {
            return Err(Error::limit("PDF revision object limit exceeded"));
        }
        let id = self.next_id;
        self.next_id += 1;
        Ok(id)
    }

    /// Append an indirect object with an already serialized body.
    pub(crate) fn append_object(&mut self, id: u32, generation: u16, body: &[u8]) -> Result<()> {
        if self.objects.iter().any(|(existing, _, _)| *existing == id) {
            return Err(Error::format("PDF revision objects alias each other"));
        }
        let offset = self.input.len() + self.body.len();
        self.body
            .extend_from_slice(format!("{id} {generation} obj\n").as_bytes());
        self.body.extend_from_slice(body);
        if !body.ends_with(b"\n") {
            self.body.push(b'\n');
        }
        self.body.extend_from_slice(b"endobj\n");
        self.objects.push((id, generation, offset));
        if self.input.len() + self.body.len() > Limits::MAX_INPUT as usize {
            return Err(Error::limit("Written PDF exceeds 128 MiB"));
        }
        Ok(())
    }

    /// Append an object whose value is serialized with the shared writer.
    pub(crate) fn append_value(
        &mut self,
        id: u32,
        generation: u16,
        value: &PdfValue,
    ) -> Result<()> {
        let mut body = Vec::new();
        write_value(&mut body, value, self.input);
        self.append_object(id, generation, &body)
    }

    /// Finish the revision, returning original input bytes plus the appended update.
    pub(crate) fn finish(
        self,
        doc: &EditDocument<'a>,
        root_override: Option<(u32, u16)>,
        info_override: Option<(u32, u16)>,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<u8>> {
        check_cancelled(control)?;
        let mut out = Vec::with_capacity(self.input.len() + self.body.len() + 512);
        out.extend_from_slice(self.input);
        if !self.input.ends_with(b"\n") {
            out.push(b'\n');
        }
        out.extend_from_slice(&self.body);
        let mut sorted = self.objects.clone();
        sorted.sort_by_key(|(id, _, _)| *id);
        let xref_start = out.len();
        out.extend_from_slice(b"xref\n");
        for (id, generation, offset) in &sorted {
            // Offsets account for an inserted newline after inputs that lacked one.
            let adjusted = offset + usize::from(!self.input.ends_with(b"\n"));
            out.extend_from_slice(
                format!("{id} 1\n{adjusted:010} {generation:05} n \n").as_bytes(),
            );
        }
        let size = self.next_id;
        out.extend_from_slice(
            format!("trailer\n<< /Size {size} /Prev {} /Root ", doc.startxref()).as_bytes(),
        );
        if let Some((root_id, generation)) = root_override {
            out.extend_from_slice(format!("{root_id} {generation} R").as_bytes());
        } else {
            let root = doc
                .trailer()
                .get(b"Root")
                .ok_or_else(|| Error::format("PDF trailer lacks Root"))?;
            write_value(&mut out, root, self.input);
        }
        if let Some((info_id, generation)) = info_override {
            out.extend_from_slice(format!(" /Info {info_id} {generation} R").as_bytes());
        } else if let Some(info) = doc.trailer().get(b"Info") {
            out.extend_from_slice(b" /Info ");
            write_value(&mut out, info, self.input);
        }
        if let Some(id) = doc.trailer().get(b"ID") {
            out.extend_from_slice(b" /ID ");
            write_value(&mut out, id, self.input);
        }
        out.extend_from_slice(format!(" >>\nstartxref\n{xref_start}\n%%EOF\n").as_bytes());
        if out.len() > Limits::MAX_INPUT as usize {
            return Err(Error::limit("Written PDF exceeds 128 MiB"));
        }
        poll_control(control, Stage::Export, out.len() as u64, out.len() as u64)?;
        Ok(out)
    }
}

pub(crate) struct Parser<'a> {
    data: &'a [u8],
    pub(crate) pos: usize,
    base: Option<usize>,
    values: usize,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(data: &'a [u8], pos: usize, base: Option<usize>) -> Self {
        Self {
            data,
            pos,
            base,
            values: 0,
        }
    }

    fn global_span(&self, start: usize, end: usize) -> Option<Span> {
        self.base.map(|base| Span {
            start: base + start,
            end: base + end,
        })
    }

    pub(crate) fn skip_ws(&mut self) {
        loop {
            while self.pos < self.data.len() && self.data[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.pos < self.data.len() && self.data[self.pos] == b'%' {
                while self.pos < self.data.len()
                    && self.data[self.pos] != b'\n'
                    && self.data[self.pos] != b'\r'
                {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn next_byte(&mut self) -> Result<u8> {
        self.skip_ws();
        let byte = self
            .data
            .get(self.pos)
            .copied()
            .ok_or_else(|| Error::format("Unexpected end of PDF data"))?;
        self.pos += 1;
        Ok(byte)
    }

    pub(crate) fn consume_keyword(&mut self, keyword: &[u8]) -> bool {
        self.skip_ws();
        if self.data[self.pos..].starts_with(keyword) {
            let end = self.pos + keyword.len();
            if end == self.data.len()
                || is_delimiter(self.data[end])
                || self.data[end].is_ascii_whitespace()
            {
                self.pos = end;
                return true;
            }
        }
        false
    }

    pub(crate) fn expect_keyword(&mut self, keyword: &[u8]) -> Result<()> {
        if self.consume_keyword(keyword) {
            Ok(())
        } else {
            Err(Error::format(format!(
                "Expected PDF keyword {}",
                String::from_utf8_lossy(keyword)
            )))
        }
    }

    pub(crate) fn consume_stream_eol(&mut self) -> Result<()> {
        if self.pos < self.data.len() && self.data[self.pos] == b'\r' {
            self.pos += 1;
            if self.pos < self.data.len() && self.data[self.pos] == b'\n' {
                self.pos += 1;
            }
        } else if self.pos < self.data.len() && self.data[self.pos] == b'\n' {
            self.pos += 1;
        } else {
            return Err(Error::format("PDF stream keyword must be followed by EOL"));
        }
        Ok(())
    }

    pub(crate) fn parse_unsigned(&mut self) -> Result<u64> {
        self.skip_ws();
        let start = self.pos;
        let mut value = 0u64;
        while self.pos < self.data.len() && self.data[self.pos].is_ascii_digit() {
            value = value
                .checked_mul(10)
                .and_then(|v| v.checked_add(u64::from(self.data[self.pos] - b'0')))
                .ok_or_else(|| Error::format("PDF integer overflow"))?;
            self.pos += 1;
        }
        if self.pos == start {
            return Err(Error::format("Expected unsigned PDF integer"));
        }
        Ok(value)
    }

    pub(crate) fn parse_value(&mut self, depth: usize) -> Result<PdfValue> {
        if depth >= MAX_VALUE_DEPTH {
            return Err(Error::limit("PDF object nesting limit"));
        }
        self.values += 1;
        if self.values > MAX_VALUES_PER_OBJECT {
            return Err(Error::limit("PDF object value budget"));
        }
        self.skip_ws();
        let start = self.pos;
        let byte = *self
            .data
            .get(self.pos)
            .ok_or_else(|| Error::format("Unexpected end of PDF object"))?;
        let mut value = match byte {
            b'/' => self.parse_name()?,
            b'(' => self.parse_literal_string()?,
            b'<' => {
                if self.data.get(self.pos + 1) == Some(&b'<') {
                    self.parse_dict(depth)?
                } else {
                    self.parse_hex_string()?
                }
            }
            b'[' => self.parse_array(depth)?,
            b't' => {
                self.expect_keyword(b"true")?;
                PdfValue::bool(true)
            }
            b'f' => {
                self.expect_keyword(b"false")?;
                PdfValue::bool(false)
            }
            b'n' => {
                self.expect_keyword(b"null")?;
                PdfValue::null()
            }
            b'+' | b'-' | b'.' | b'0'..=b'9' => self.parse_number_or_ref()?,
            _ => return Err(Error::format("Invalid PDF object token")),
        };
        if value.span.is_none() && !matches!(value.kind, PdfKind::Ref(_, _)) {
            value.span = self.global_span(start, self.pos);
        }
        Ok(value)
    }

    fn parse_name(&mut self) -> Result<PdfValue> {
        self.pos += 1;
        let mut name = Vec::new();
        while self.pos < self.data.len() {
            let byte = self.data[self.pos];
            if byte.is_ascii_whitespace() || is_delimiter(byte) {
                break;
            }
            if byte == b'#' {
                if self.pos + 2 >= self.data.len() {
                    return Err(Error::format("Truncated PDF name escape"));
                }
                let hi = hex_digit(self.data[self.pos + 1])
                    .ok_or_else(|| Error::format("Invalid PDF name escape"))?;
                let lo = hex_digit(self.data[self.pos + 2])
                    .ok_or_else(|| Error::format("Invalid PDF name escape"))?;
                name.push((hi << 4) | lo);
                self.pos += 3;
            } else {
                name.push(byte);
                self.pos += 1;
            }
        }
        Ok(PdfValue::name(name))
    }

    fn parse_literal_string(&mut self) -> Result<PdfValue> {
        self.pos += 1;
        let mut out = Vec::new();
        let mut depth = 1usize;
        while self.pos < self.data.len() {
            let byte = self.data[self.pos];
            self.pos += 1;
            match byte {
                b'(' => {
                    depth += 1;
                    if depth > 128 {
                        return Err(Error::limit("PDF string nesting limit"));
                    }
                    out.push(b'(');
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(PdfValue::string(out));
                    }
                    out.push(b')');
                }
                b'\\' => {
                    let escape = *self
                        .data
                        .get(self.pos)
                        .ok_or_else(|| Error::format("Truncated PDF string escape"))?;
                    self.pos += 1;
                    match escape {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'(' => out.push(b'('),
                        b')' => out.push(b')'),
                        b'\\' => out.push(b'\\'),
                        b'\r' => {
                            if self.data.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut value = u32::from(escape - b'0');
                            for _ in 0..2 {
                                if let Some(&next) = self.data.get(self.pos)
                                    && (b'0'..=b'7').contains(&next)
                                {
                                    value = value * 8 + u32::from(next - b'0');
                                    self.pos += 1;
                                } else {
                                    break;
                                }
                            }
                            out.push((value & 0xff) as u8);
                        }
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
            if out.len() > 64 * 1024 * 1024 {
                return Err(Error::limit("PDF string exceeds 64 MiB"));
            }
        }
        Err(Error::format("Unterminated PDF literal string"))
    }

    fn parse_hex_string(&mut self) -> Result<PdfValue> {
        self.pos += 1;
        let mut out = Vec::new();
        let mut high: Option<u8> = None;
        while self.pos < self.data.len() {
            let byte = self.data[self.pos];
            self.pos += 1;
            if byte == b'>' {
                if let Some(hi) = high {
                    out.push(hi << 4);
                }
                return Ok(PdfValue::string(out));
            }
            if byte.is_ascii_whitespace() {
                continue;
            }
            let digit =
                hex_digit(byte).ok_or_else(|| Error::format("Invalid PDF hex string digit"))?;
            if let Some(hi) = high.take() {
                out.push((hi << 4) | digit);
            } else {
                high = Some(digit);
            }
            if out.len() > 64 * 1024 * 1024 {
                return Err(Error::limit("PDF string exceeds 64 MiB"));
            }
        }
        Err(Error::format("Unterminated PDF hex string"))
    }

    fn parse_array(&mut self, depth: usize) -> Result<PdfValue> {
        let start = self.pos;
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            match self.data.get(self.pos) {
                Some(b']') => {
                    self.pos += 1;
                    let mut value = PdfValue::array(items);
                    value.span = self.global_span(start, self.pos);
                    return Ok(value);
                }
                None => return Err(Error::format("Unterminated PDF array")),
                _ => items.push(self.parse_value(depth + 1)?),
            }
        }
    }

    fn parse_dict(&mut self, depth: usize) -> Result<PdfValue> {
        let start = self.pos;
        self.pos += 2;
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            match self.data.get(self.pos) {
                Some(b'>') => {
                    if self.data.get(self.pos + 1) != Some(&b'>') {
                        return Err(Error::format("Invalid PDF dictionary terminator"));
                    }
                    self.pos += 2;
                    let mut value = PdfValue::dict(PdfDict {
                        entries: Arc::new(entries),
                    });
                    value.span = self.global_span(start, self.pos);
                    return Ok(value);
                }
                Some(b'/') => {
                    let PdfKind::Name(key) = self.parse_name()?.kind else {
                        unreachable!()
                    };
                    let value = self.parse_value(depth + 1)?;
                    entries.push((key, value));
                }
                None => return Err(Error::format("Unterminated PDF dictionary")),
                _ => return Err(Error::format("PDF dictionary key must be a name")),
            }
        }
    }

    fn parse_number_or_ref(&mut self) -> Result<PdfValue> {
        let start = self.pos;
        if matches!(self.data.get(self.pos), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut digits = 0usize;
        let mut saw_dot = false;
        while self.pos < self.data.len() {
            let byte = self.data[self.pos];
            if byte.is_ascii_digit() {
                digits += 1;
                self.pos += 1;
            } else if byte == b'.' && !saw_dot {
                saw_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if digits == 0 {
            return Err(Error::format("Invalid PDF number"));
        }
        let token = &self.data[start..self.pos];
        if !saw_dot
            && let Ok(text) = std::str::from_utf8(token)
            && let Ok(int_value) = text.parse::<i64>()
        {
            let saved = self.pos;
            let first = int_value;
            if (0..=i64::from(MAX_OBJECTS)).contains(&first) {
                self.skip_ws();
                let gen_start = self.pos;
                let mut gen_digits = 0usize;
                while self.pos < self.data.len() && self.data[self.pos].is_ascii_digit() {
                    self.pos += 1;
                    gen_digits += 1;
                }
                if gen_digits > 0 && gen_digits <= 5 {
                    let gen_end = self.pos;
                    self.skip_ws();
                    if self.pos < self.data.len()
                        && self.data[self.pos] == b'R'
                        && (self.pos + 1 == self.data.len()
                            || self.data[self.pos + 1].is_ascii_whitespace()
                            || is_delimiter(self.data[self.pos + 1]))
                    {
                        let gen_text =
                            std::str::from_utf8(&self.data[gen_start..gen_end]).unwrap_or("");
                        if let Ok(generation) = gen_text.parse::<u16>() {
                            self.pos += 1;
                            return Ok(PdfValue::reference(first as u32, generation));
                        }
                    }
                }
                self.pos = saved;
            }
            return Ok(PdfValue::int(int_value));
        }
        if !saw_dot {
            return Err(Error::limit("PDF integer exceeds signed 64-bit range"));
        }
        let text = std::str::from_utf8(token).map_err(|_| Error::format("Invalid PDF number"))?;
        let value = text
            .parse::<f64>()
            .map_err(|_| Error::format("Invalid PDF real number"))?;
        if !value.is_finite() {
            return Err(Error::format("Non-finite PDF real number"));
        }
        Ok(PdfValue::real(value))
    }
}

fn is_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(header: &[u8], data: &[u8], count: i64) -> PdfValue {
        let mut dict = PdfDict::new();
        dict.insert(b"Type", PdfValue::name(b"ObjStm"));
        dict.insert(b"N", PdfValue::int(count));
        dict.insert(
            b"First",
            PdfValue::int(i64::try_from(header.len()).unwrap()),
        );
        PdfValue::new(PdfKind::Stream(PdfStream {
            dict,
            data: Arc::new([header, data].concat()),
        }))
    }

    #[test]
    fn only_the_active_xref_slot_can_disambiguate_an_object_stream() {
        let stream = container(b"2 0 2 3 ", b"11 22", 2);
        assert!(ObjectStream::decode(&stream, None).is_err());
        for index in [0, 1, 2] {
            let map = HashMap::from([(
                2,
                XrefEntry::Compressed {
                    container: 3,
                    index,
                },
            )]);
            assert!(ObjectStream::decode(&stream, Some((&map, 4))).is_err());
            let objects = ObjectStream::decode(&stream, Some((&map, 3)));
            if index == 2 {
                assert!(objects.is_err());
            } else {
                let objects = objects.unwrap();
                assert_eq!(
                    objects.object(index, 2).unwrap().as_int(),
                    Some(if index == 0 { 11 } else { 22 })
                );
                assert!(objects.object(index, 3).is_err());
            }
        }
    }

    #[test]
    fn compressed_members_have_independent_parse_boundaries_and_bounded_reuse() {
        let value = container(b"2 0 4 3 8 5 ", b"42 [ 1 0 R", 3);
        let stream = ObjectStream::decode(&value, None).unwrap();
        assert!(stream.cacheable());
        assert_eq!(stream.object(0, 2).unwrap().as_int(), Some(42));
        assert!(stream.object(1, 4).is_err());
        assert!(stream.object(2, 8).is_err());
        assert!(stream.object(3, 8).is_err());
        let big = container(b"2 0 ", &vec![b' '; 1024 * 1024], 1);
        assert!(!ObjectStream::decode(&big, None).unwrap().cacheable());
    }

    #[test]
    fn shared_streams_keep_their_bytes_when_editing_a_reference() {
        let mut dict = PdfDict::new();
        dict.insert(b"Name", PdfValue::name(b"Old"));
        let original = PdfStream {
            dict,
            data: Arc::new(b"q 0 g Q".to_vec()),
        };
        let mut copy = original.clone();
        copy.dict.insert(b"Name", PdfValue::name(b"New"));
        assert!(Arc::ptr_eq(&original.data, &copy.data));
        let mut bytes = Vec::new();
        write_value(&mut bytes, &PdfValue::new(PdfKind::Stream(copy)), &[]);
        assert_eq!(
            bytes,
            b"<< /Name /New /Length 7 >>\nstream\nq 0 g Q\nendstream"
        );
        assert_eq!(
            original.dict.get(b"Name").unwrap().as_name().unwrap(),
            b"Old"
        );
    }

    #[test]
    fn editing_a_shared_dictionary_preserves_the_original_entries() {
        let input = b"<< /A 1 /A 2 /Nested << /B 3 >> >>";
        let original = Parser::new(input, 0, Some(0))
            .parse_value(0)
            .unwrap()
            .into_dict()
            .unwrap();
        let mut copy = original.clone();
        assert!(Arc::ptr_eq(&copy.entries, &original.entries));
        copy.insert(b"A", PdfValue::int(4));
        assert_eq!(copy.get(b"A").and_then(PdfValue::as_int), Some(4));
        assert_eq!(original.get(b"A").and_then(PdfValue::as_int), Some(2));
        let mut nested = copy.get(b"Nested").unwrap().clone().into_dict().unwrap();
        nested.remove(b"B");
        nested.insert(b"C", PdfValue::int(5));
        copy.insert(b"Nested", PdfValue::dict(nested));
        copy.remove(b"A");
        let mut bytes = Vec::new();
        write_dict(&mut bytes, &copy, input, &[]);
        assert_eq!(bytes, b"<< /Nested << /C 5 >> >>");
        bytes.clear();
        write_dict(&mut bytes, &original, input, &[]);
        assert_eq!(bytes, input);
    }
}
