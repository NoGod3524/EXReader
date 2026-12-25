// SPDX-License-Identifier: MIT

//! Random-access PDF reading. Only the selected page and its dependency graph
//! are serialized for the slice-based renderer. The transport is never padded
//! with dummy bytes, including when its logical length exceeds MAX_INPUT.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{
    Control, Error, Limits, Result, Stage, Status, check_cancelled, poll_control,
};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedText, McidRef, NavigationItem, PageAnnotation, RenderOptions,
    TileRect,
};
use exreader_core::source::{ByteSource, read_exact_at};
use exreader_core::text::MetadataEntry;

use crate::edit::{self, Parser, PdfDict, PdfKind, PdfStream, PdfValue, XrefEntry};
use crate::{PdfDocument, PdfOpenOptions, PdfSecurityInfo};

type Id = (u32, u16);
const MAX_WINDOW: usize = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

struct Borrowed<'a>(&'a dyn ByteSource);
impl ByteSource for Borrowed<'_> {
    fn size(&self) -> u64 {
        self.0.size()
    }
    fn read_at(&self, offset: u64, bytes: &mut [u8]) -> Result<usize> {
        self.0.read_at(offset, bytes)
    }
}

/// Chunk size and LRU storage budget, in bytes. Zero selects the core default.
#[derive(Clone, Copy, Default, Debug)]
pub struct PdfSourceOptions {
    /// Largest single request made to the source.
    pub chunk_size: usize,
    /// Budget for encoded chunks. Parser and decoded page data are separate.
    pub cache_budget: usize,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<usize, (u64, Arc<[u8]>)>,
    ages: BTreeMap<u64, usize>,
    clock: u64,
}

struct Input<'a> {
    source: Arc<dyn ByteSource + 'a>,
    len: usize,
    unit: usize,
    slots: usize,
    cache: Mutex<Cache>,
}

impl Input<'_> {
    fn chunk(&self, start: usize, control: Option<&Control<'_>>) -> Result<Arc<[u8]>> {
        check_cancelled(control)?;
        let lock = || {
            self.cache
                .lock()
                .map_err(|_| Error::io("PDF chunk cache lock poisoned"))
        };
        let reusable = {
            let mut cache = lock()?;
            if let Some((age, bytes)) = cache.entries.remove(&start) {
                cache.ages.remove(&age);
                cache.clock += 1;
                let now = cache.clock;
                cache.entries.insert(start, (now, bytes.clone()));
                cache.ages.insert(now, start);
                return Ok(bytes);
            }
            if cache.entries.len() >= self.slots {
                cache
                    .ages
                    .pop_first()
                    .and_then(|(_, key)| cache.entries.remove(&key))
                    .map(|(_, bytes)| bytes)
            } else {
                None
            }
        };
        // All slots have equal capacity, including the last short range.
        // Reuse an evicted slot only when no concurrent reader holds it.
        // Do not publish a partially filled buffer or hold a cache lock while
        // invoking the host. append() bounds the final range by file length.
        let mut bytes = reusable.unwrap_or_else(|| Arc::from(vec![0; self.unit]));
        let n = self.unit.min(self.len - start);
        read_exact_at(
            self.source.as_ref(),
            start as u64,
            &mut Arc::make_mut(&mut bytes)[..n],
            control,
        )?;
        check_cancelled(control)?;
        let mut cache = lock()?;
        if !cache.entries.contains_key(&start) {
            if cache.entries.len() >= self.slots
                && let Some((_, key)) = cache.ages.pop_first()
            {
                cache.entries.remove(&key);
            }
            cache.clock += 1;
            let now = cache.clock;
            cache.entries.insert(start, (now, bytes.clone()));
            cache.ages.insert(now, start);
        }
        Ok(bytes)
    }
    fn append(
        &self,
        buf: &mut Vec<u8>,
        mut pos: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if pos > end || end > self.len {
            return Err(Error::format("PDF range exceeds source"));
        }
        if end - pos > (Limits::MAX_INPUT as usize).saturating_sub(buf.len()) {
            return Err(Error::limit("PDF range exceeds input budget"));
        }
        while pos < end {
            let start = pos / self.unit * self.unit;
            let chunk = self.chunk(start, control)?;
            let next = end.min(start + chunk.len());
            buf.extend_from_slice(&chunk[pos - start..next - start]);
            pos = next;
        }
        Ok(())
    }
    // Parsing retries grow geometrically, without refetching the preceding bytes.
    fn parse<T>(
        &self,
        pos: usize,
        end: usize,
        control: Option<&Control<'_>>,
        mut parse: impl FnMut(&[u8]) -> Result<T>,
    ) -> Result<T> {
        if pos >= end {
            return Err(Error::format("PDF offset out of bounds"));
        }
        let bound = (end - pos).min(MAX_WINDOW);
        let mut len = bound.min((self.unit - pos % self.unit).clamp(64, 512));
        let mut buf = Vec::new();
        loop {
            let offset = pos + buf.len();
            self.append(&mut buf, offset, pos + len, control)?;
            match parse(&buf) {
                Err(e) if e.status == Status::Format && len < bound => len = (2 * len).min(bound),
                result => return result,
            }
        }
    }
}

#[derive(Default)]
struct Index {
    entries: HashMap<u32, XrefEntry>,
    trailer: PdfDict,
    base: usize,
    end: usize,
}
fn reference(value: Option<&PdfValue>) -> Result<Id> {
    value
        .and_then(edit::EditDocument::reference_id)
        .ok_or_else(|| Error::format("Expected indirect PDF reference"))
}

impl Index {
    fn section(
        &mut self,
        input: &Input<'_>,
        offset: usize,
        control: Option<&Control<'_>>,
    ) -> Result<PdfDict> {
        let (trailer, mut entries) = input.parse(self.base + offset, self.end, control, |buf| {
            let mut entries = HashMap::new();
            let (trailer, _, _) =
                edit::parse_xref_section(buf, 0, &mut entries, input.len - self.base)?;
            Ok((trailer, entries))
        })?;
        if trailer.get(b"Encrypt").is_some_and(|e| !e.is_null()) {
            return Err(Error::unsupported(
                "Encryption requires authenticated full-document loading",
            ));
        }
        if let Some(hybrid) = trailer.get(b"XRefStm") {
            let offset = hybrid
                .as_int()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n < input.len - self.base)
                .ok_or_else(|| Error::format("Invalid hybrid xref offset"))?;
            let extra = input.parse(self.base + offset, self.end, control, |buf| {
                let mut extra = HashMap::new();
                let (dict, _, _) =
                    edit::parse_xref_stream(buf, 0, &mut extra, input.len - self.base)?;
                if dict.contains(b"Encrypt") {
                    return Err(Error::unsupported("Encrypted hybrid PDF"));
                }
                Ok(extra)
            })?;
            entries.extend(extra);
        }
        for (id, entry) in entries {
            self.entries.entry(id).or_insert(entry);
        }
        for (key, value) in trailer.entries.iter().rev() {
            if !self.trailer.contains(key) {
                self.trailer.entries.push((key.clone(), value.clone()));
            }
        }
        Ok(trailer)
    }
    fn tail(input: &Input<'_>, base: usize, control: Option<&Control<'_>>) -> Result<Self> {
        let mut buf = Vec::new();
        // Most trailers fit in the final chunk. Avoid fetching unrelated
        // resources preceding it unless the short suffix omits startxref.
        let start = input.len.saturating_sub(256);
        input.append(&mut buf, start, input.len, control)?;
        if let Some(suffix) = crate::framing_suffix(&buf, base) {
            buf.extend_from_slice(suffix);
        }
        let mut offset = match edit::find_startxref(&buf, input.len - base) {
            Ok(n) => n,
            Err(_) if start > 0 => {
                let mut extended = Vec::new();
                input.append(
                    &mut extended,
                    input.len.saturating_sub(2048),
                    start,
                    control,
                )?;
                extended.extend_from_slice(&buf);
                edit::find_startxref(&extended, input.len - base)?
            }
            Err(e) => return Err(e),
        };
        let mut index = Self {
            base,
            end: input.len,
            ..Self::default()
        };
        let mut visited = HashSet::new();
        loop {
            if !visited.insert(offset) {
                return Err(Error::format("Cyclic PDF xref"));
            }
            if visited.len() > 256 {
                return Err(Error::limit("PDF xref depth exceeded"));
            }
            let trailer = index.section(input, offset, control)?;
            let Some(prev) = trailer.get(b"Prev") else {
                break;
            };
            offset = prev
                .as_int()
                .and_then(|v| usize::try_from(v).ok())
                .filter(|v| *v < input.len - base)
                .ok_or_else(|| Error::format("Invalid PDF Prev"))?;
        }
        Ok(index)
    }
    fn object(
        &self,
        input: &Input<'_>,
        id: Id,
        depth: usize,
        control: Option<&Control<'_>>,
    ) -> Result<PdfValue> {
        if depth >= MAX_DEPTH {
            return Err(Error::format("Cyclic PDF stream reference"));
        }
        let offset = match self.entries.get(&id.0) {
            Some(XrefEntry::InUse { offset, generation }) if *generation == id.1 => {
                self.base + *offset
            }
            Some(XrefEntry::Compressed { container, index }) => {
                if !matches!(self.entries.get(container), Some(XrefEntry::InUse { .. }))
                    || id.1 != 0
                {
                    return Err(Error::format("Invalid PDF object stream reference"));
                }
                let stream = self.object(input, (*container, 0), depth + 1, control)?;
                return edit::compressed_object(&stream, *index, id.0);
            }
            _ => return Err(Error::format("Missing PDF object")),
        };
        let (value, data_start) = input.parse(offset, self.end, control, |buf| {
            let mut parser = Parser::new(buf, 0, None);
            if parser.parse_unsigned()? != u64::from(id.0)
                || parser.parse_unsigned()? != u64::from(id.1)
            {
                return Err(Error::format("PDF object identity mismatch"));
            }
            parser.expect_keyword(b"obj")?;
            let value = parser.parse_value(0)?;
            if parser.consume_keyword(b"stream") {
                parser.consume_stream_eol()?;
                if parser.pos == buf.len() && buf.last() == Some(&b'\r') {
                    return Err(Error::format("Incomplete stream EOL"));
                }
                Ok((value, Some(offset + parser.pos)))
            } else {
                parser.expect_keyword(b"endobj")?;
                Ok((value, None))
            }
        })?;
        let Some(start) = data_start else {
            return Ok(value);
        };
        let mut dict = value
            .into_dict()
            .ok_or_else(|| Error::format("Expected PDF stream dictionary"))?;
        let len = match dict.get(b"Length") {
            Some(PdfValue {
                kind: PdfKind::Ref(n, g),
                ..
            }) => self.object(input, (*n, *g), depth + 1, control)?.as_int(),
            value => value.and_then(PdfValue::as_int),
        }
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| Error::format("Invalid PDF stream length"))?;
        let end = start
            .checked_add(len)
            .filter(|&end| end <= self.end)
            .ok_or_else(|| Error::format("PDF stream extends past end"))?;
        let mut data = Vec::new();
        input.append(&mut data, start, end, control)?;
        input.parse(end, self.end, control, |buf| {
            let mut parser = Parser::new(buf, 0, None);
            parser.expect_keyword(b"endstream")?;
            parser.expect_keyword(b"endobj")
        })?;
        dict.remove(b"Length");
        Ok(PdfValue::new(PdfKind::Stream(PdfStream { dict, data })))
    }
    fn dictionary(
        &self,
        input: &Input<'_>,
        id: Id,
        control: Option<&Control<'_>>,
    ) -> Result<PdfDict> {
        self.object(input, id, 0, control)?
            .into_dict()
            .ok_or_else(|| Error::format("Expected PDF dictionary"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Projection {
    Geometry,
    Content,
    Labels,
    Metadata,
    Annotations,
    Navigation,
    Layers,
}

type PageIndex = HashMap<hayro_syntax::object::ObjectIdentifier, usize>;

struct Directory {
    index: Index,
    catalog: PdfDict,
    root: Id,
    count: usize,
}
struct Entry {
    id: Id,
    dict: PdfDict,
    page: FixedPage,
}
fn count(dict: &PdfDict) -> Result<usize> {
    let n = dict
        .get(b"Count")
        .and_then(PdfValue::as_int)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| Error::format("Invalid PDF Pages count"))?;
    if n > Limits::MAX_PAGES {
        return Err(Error::limit("PDF page count exceeds limit"));
    }
    Ok(n)
}

impl Directory {
    fn load(
        input: &Input<'_>,
        index: Index,
        hint: Option<usize>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let root = reference(index.trailer.get(b"Root"))?;
        let catalog = index.dictionary(input, root, control)?;
        if catalog.get(b"Type").and_then(PdfValue::as_name) != Some(b"Catalog") {
            return Err(Error::format("Invalid PDF catalog"));
        }
        let pages = reference(catalog.get(b"Pages"))?;
        let count = match hint {
            Some(n) => n,
            None => count(&index.dictionary(input, pages, control)?)?,
        };
        Ok(Self {
            index,
            catalog,
            root,
            count,
        })
    }
    fn locate(
        &self,
        input: &Input<'_>,
        mut page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<(Id, PdfDict)> {
        let id = reference(self.catalog.get(b"Pages"))?;
        let mut dict = self.index.dictionary(input, id, control)?;
        let mut inherited = PdfDict::new();
        let mut steps = 0usize;
        for _ in 0..MAX_DEPTH {
            for key in [b"MediaBox".as_slice(), b"CropBox", b"Rotate", b"Resources"] {
                if let Some(value) = dict.get(key)
                    && !value.is_null()
                {
                    inherited.insert(key, value.clone());
                }
            }
            let kids = self.kids(input, &dict, control)?;
            let children = kids
                .as_array()
                .ok_or_else(|| Error::format("Invalid PDF Kids"))?;
            // A flat page tree can select the leaf without reading every
            // preceding sibling. Descend normally for a nested tree.
            let children = if count(&dict)? == children.len() {
                let selected = children
                    .get(page)
                    .ok_or_else(|| Error::format("PDF page count mismatch"))?;
                page = 0;
                std::slice::from_ref(selected)
            } else {
                children
            };
            let mut selected = None;
            for child in children {
                steps += 1;
                if steps > Limits::MAX_NAVIGATION_STEPS {
                    return Err(Error::limit("PDF page tree work exceeded"));
                }
                let child_id = reference(Some(child))?;
                let mut node = self.index.dictionary(input, child_id, control)?;
                let leaf = node.get(b"Type").and_then(PdfValue::as_name) == Some(b"Page");
                let span = if leaf { 1 } else { count(&node)? };
                if page >= span {
                    page -= span;
                    continue;
                }
                if leaf {
                    for (k, v) in inherited.entries {
                        if node.get(&k).is_none_or(PdfValue::is_null) {
                            node.insert(k, v);
                        }
                    }
                    return Ok((child_id, node));
                }
                selected = Some(node);
                break;
            }
            dict = selected.ok_or_else(|| Error::format("PDF page count mismatch"))?;
        }
        Err(Error::limit("PDF page tree too deep"))
    }
    // Internal destinations need the original page numbers, never the
    // one-page renderer's numbering. Walk only dictionaries, not page contents.
    fn page_index(&self, input: &Input<'_>, control: Option<&Control<'_>>) -> Result<PageIndex> {
        let mut pages = PageIndex::new();
        let mut visited = HashSet::new();
        let mut todo = vec![reference(self.catalog.get(b"Pages"))?];
        while let Some(id) = todo.pop() {
            check_cancelled(control)?;
            if visited.len() >= Limits::MAX_NODES {
                return Err(Error::limit("PDF page index limit"));
            }
            if !visited.insert(id) {
                return Err(Error::format("Cyclic PDF page tree"));
            }
            let dict = self.index.dictionary(input, id, control)?;
            match dict.get(b"Type").and_then(PdfValue::as_name) {
                Some(b"Page") => {
                    let key = hayro_syntax::object::ObjectIdentifier::new(id.0, i32::from(id.1));
                    pages.insert(key, pages.len());
                }
                Some(b"Pages") => {
                    let children = self.kids(input, &dict, control)?;
                    let kids = children
                        .as_array()
                        .ok_or_else(|| Error::format("Invalid PDF Kids"))?;
                    if todo.len() + kids.len() > Limits::MAX_PAGES {
                        return Err(Error::limit("PDF page count exceeds limit"));
                    }
                    for kid in kids.iter().rev() {
                        todo.push(reference(Some(kid))?);
                    }
                }
                _ => return Err(Error::format("Invalid PDF page tree node")),
            }
        }
        if pages.len() != self.count {
            return Err(Error::format("PDF page count mismatch"));
        }
        Ok(pages)
    }
    fn kids(
        &self,
        input: &Input<'_>,
        dict: &PdfDict,
        control: Option<&Control<'_>>,
    ) -> Result<PdfValue> {
        match dict.get(b"Kids") {
            Some(PdfValue {
                kind: PdfKind::Ref(n, g),
                ..
            }) => self.index.object(input, (*n, *g), 0, control),
            Some(array) => Ok(array.clone()),
            None => Err(Error::format("PDF Pages lacks Kids")),
        }
    }
    // Each projection follows only its dependencies. In particular, a geometry,
    // metadata or annotation query must not download the page's content stream.
    fn snapshot(
        &self,
        input: &Input<'_>,
        page: Id,
        dict: &PdfDict,
        projection: Projection,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<u8>> {
        let parent = reference(self.catalog.get(b"Pages"))?;
        let mut catalog = PdfDict::new();
        catalog.insert(b"Type", PdfValue::name(b"Catalog"));
        catalog.insert(b"Pages", PdfValue::reference(parent.0, parent.1));
        let keys: &[&[u8]] = match projection {
            Projection::Geometry => &[],
            Projection::Content | Projection::Layers => &[b"OCProperties"],
            Projection::Metadata => &[b"Metadata"],
            Projection::Labels => &[b"PageLabels"],
            Projection::Navigation => &[b"Outlines", b"StructTreeRoot", b"Dests"],
            Projection::Annotations => &[b"OCProperties", b"Dests"],
        };
        for &key in keys {
            if let Some(value) = self.catalog.get(key) {
                catalog.insert(key, value.clone());
            }
        }
        if projection == Projection::Content
            && dict.contains(b"Annots")
            && let Some(form) = self.catalog.get(b"AcroForm")
        {
            let resolved = match &form.kind {
                PdfKind::Ref(n, g) => self.index.object(input, (*n, *g), 0, control)?,
                _ => form.clone(),
            };
            if let Some(form_dict) = resolved.as_dict() {
                let mut subset = PdfDict::new();
                for key in [b"NeedAppearances".as_slice(), b"DA", b"Q", b"DR"] {
                    if let Some(v) = form_dict.get(key) {
                        subset.insert(key, v.clone());
                    }
                }
                if !subset.entries.is_empty() {
                    catalog.insert(b"AcroForm", PdfValue::dict(subset));
                }
            }
        }
        if matches!(projection, Projection::Navigation | Projection::Annotations)
            && let Some(names) = self.catalog.get(b"Names")
        {
            let resolved = match &names.kind {
                PdfKind::Ref(n, g) => self.index.object(input, (*n, *g), 0, control)?,
                _ => names.clone(),
            };
            if let Some(dests) = resolved.as_dict().and_then(|dict| dict.get(b"Dests")) {
                let mut names = PdfDict::new();
                names.insert(b"Dests", dests.clone());
                catalog.insert(b"Names", PdfValue::dict(names));
            }
        }
        let mut pages = PdfDict::new();
        pages.insert(b"Type", PdfValue::name(b"Pages"));
        pages.insert(b"Count", PdfValue::int(1));
        pages.insert(
            b"Kids",
            PdfValue::array(vec![PdfValue::reference(page.0, page.1)]),
        );
        let mut leaf = PdfDict::new();
        leaf.insert(b"Parent", PdfValue::reference(parent.0, parent.1));
        for (key, v) in &dict.entries {
            if matches!(
                key.as_slice(),
                b"Type" | b"MediaBox" | b"CropBox" | b"UserUnit" | b"Rotate"
            ) || (projection == Projection::Annotations && key == b"Annots")
                || (projection == Projection::Content
                    && matches!(
                        key.as_slice(),
                        b"Contents" | b"Resources" | b"Group" | b"Annots"
                    ))
            {
                leaf.insert(key.clone(), v.clone());
            }
        }
        let mut buf = b"%PDF-1.7\n".to_vec();
        let mut offsets = BTreeMap::new();
        let mut pending = Vec::new();
        let mut info = Vec::new();
        if projection == Projection::Metadata
            && let Some(value) = self.index.trailer.get(b"Info")
        {
            collect_refs(value, &mut pending)?;
            info.extend_from_slice(b" /Info ");
            edit::write_value(&mut info, value, &[]);
        }
        let mut seeds = vec![
            (self.root, PdfValue::dict(catalog)),
            (parent, PdfValue::dict(pages)),
            (page, PdfValue::dict(leaf)),
        ];
        loop {
            check_cancelled(control)?;
            let (id, value) = if let Some(seed) = seeds.pop() {
                seed
            } else if let Some(id) = pending.pop() {
                if offsets.contains_key(&id) {
                    continue;
                }
                let value = self.index.object(input, id, 0, control)?;
                if value
                    .as_dict()
                    .and_then(|d| d.get(b"Type"))
                    .and_then(PdfValue::as_name)
                    .is_some_and(|t| matches!(t, b"Pages" | b"Page" | b"Catalog"))
                {
                    continue;
                }
                (id, value)
            } else {
                break;
            };
            if offsets.len() >= Limits::MAX_NODES {
                return Err(Error::limit("PDF page object limit"));
            }
            collect_refs(&value, &mut pending)?;
            offsets.insert(id, buf.len());
            writeln!(buf, "{} {} obj", id.0, id.1).unwrap();
            edit::write_value(&mut buf, &value, &[]);
            buf.extend_from_slice(b"\nendobj\n");
            if buf.len() as u64 > Limits::MAX_INPUT {
                return Err(Error::limit("PDF page snapshot exceeds input budget"));
            }
        }
        let xref = buf.len();
        buf.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \n");
        let mut size = 1;
        for ((n, g), offset) in offsets {
            size = n + 1;
            writeln!(buf, "{n} 1\n{offset:010} {g:05} n ").unwrap();
        }
        write!(
            buf,
            "trailer\n<< /Root {} {} R /Size {size}",
            self.root.0, self.root.1
        )
        .unwrap();
        buf.extend_from_slice(&info);
        writeln!(buf, " >>\nstartxref\n{xref}\n%%EOF").unwrap();
        Ok(buf)
    }
}
fn collect_refs(value: &PdfValue, out: &mut Vec<Id>) -> Result<()> {
    match &value.kind {
        PdfKind::Ref(n, g) => {
            if out.len() >= Limits::MAX_NODES {
                return Err(Error::limit("PDF page reference limit"));
            }
            out.push((*n, *g));
        }
        PdfKind::Array(values) => {
            for v in values {
                collect_refs(v, out)?;
            }
        }
        PdfKind::Dict(d) | PdfKind::Stream(PdfStream { dict: d, .. }) => {
            for (_, v) in &d.entries {
                collect_refs(v, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A seekable PDF with an immutable transport and a lazy page directory.
/// Document-wide operations can materialize the full file. Encrypted
/// files use the authenticated/full parser from the start.
pub struct PdfSourceDocument<'a> {
    input: Input<'a>,
    title: String,
    version: &'static str,
    options: PdfOpenOptions,
    native_reader: bool,
    base: usize,
    first: Option<(usize, Id, Directory)>,
    directory: OnceLock<Directory>,
    entries: Vec<OnceLock<Entry>>,
    full: OnceLock<PdfDocument>,
    labels: OnceLock<Vec<String>>,
    page_index: OnceLock<PageIndex>,
    layers: OnceLock<PdfDocument>,
    recent: Mutex<Option<(usize, Arc<PdfDocument>)>>,
}
impl std::fmt::Debug for PdfSourceDocument<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfSourceDocument")
            .field("page_count", &self.page_count())
            .field("materialized", &self.full.get().is_some())
            .finish_non_exhaustive()
    }
}

impl<'a> PdfSourceDocument<'a> {
    /// Retain a host-owned source. The source must stay immutable while open.
    pub fn open(
        source: Arc<dyn ByteSource + 'a>,
        title: impl Into<String>,
        options: &PdfOpenOptions,
        config: PdfSourceOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::open_mode(source, title.into(), options, config, false, control)
    }

    /// Stream a PDF with the rendering and text conventions of
    /// [`PdfDocument::open_reader_memory`]. Only the requested objects are
    /// read unless an operation needs a complete document.
    pub fn open_reader(
        source: Arc<dyn ByteSource + 'a>,
        title: impl Into<String>,
        options: &PdfOpenOptions,
        config: PdfSourceOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::open_mode(source, title.into(), options, config, true, control)
    }

    fn open_mode(
        source: Arc<dyn ByteSource + 'a>,
        title: String,
        options: &PdfOpenOptions,
        config: PdfSourceOptions,
        native_reader: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let len = source.size();
        if len == 0 {
            return Err(Error::argument("Empty PDF source"));
        }
        if len > i32::MAX as u64 {
            return Err(Error::limit("PDF source exceeds address limit"));
        }
        if options
            .password
            .as_ref()
            .is_some_and(|s| s.len() > Limits::MAX_PASSWORD_BYTES)
        {
            return Err(Error::limit("PDF password exceeds 1024 bytes"));
        }
        let len = len as usize;
        let unit = if config.chunk_size == 0 {
            Limits::DEFAULT_SOURCE_CHUNK_SIZE
        } else {
            config.chunk_size
        };
        let budget = if config.cache_budget == 0 {
            Limits::DEFAULT_SOURCE_CACHE_BUDGET
        } else {
            config.cache_budget
        };
        if unit as u64 > Limits::MAX_INPUT || budget as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("PDF chunk/cache limit exceeded"));
        }
        if budget < unit {
            return Err(Error::argument("PDF cache must hold at least one chunk"));
        }
        let input = Input {
            source,
            len,
            unit,
            slots: (budget / unit).min(Limits::MAX_NODES),
            cache: Mutex::default(),
        };
        let mut prefix = Vec::new();
        input.append(&mut prefix, 0, len.min(512), control)?;
        if !crate::has_pdf_header(&prefix) {
            let start = prefix.len();
            input.append(&mut prefix, start, len.min(1024), control)?;
        }
        let base = prefix
            .windows(5)
            .position(|w| w == b"%PDF-")
            .ok_or_else(|| Error::format("Invalid PDF header"))?;
        let version = match edit::parse_header_version(&prefix)? {
            (1, minor @ 0..=7) => {
                ["1.0", "1.1", "1.2", "1.3", "1.4", "1.5", "1.6", "1.7"][usize::from(minor)]
            }
            (2, 0) => "2.0",
            _ => return Err(Error::format("Invalid PDF header version")),
        };
        let mut doc = Self {
            input,
            title,
            version,
            options: options.clone(),
            native_reader,
            base,
            first: None,
            directory: OnceLock::new(),
            entries: Vec::new(),
            full: OnceLock::new(),
            labels: OnceLock::new(),
            page_index: OnceLock::new(),
            layers: OnceLock::new(),
            recent: Mutex::default(),
        };
        if let Ok(Some((info, pos))) = crate::inspect::linearization(&prefix[base..])
            && info.file_length == len as u64
        {
            let end = info.first_page_end as usize;
            let first = (|| -> Result<_> {
                let offset = base + pos;
                let skip = doc.input.parse(offset, end, control, |buf| {
                    let mut p = Parser::new(buf, 0, None);
                    p.expect_keyword(b"endobj")?;
                    p.skip_ws();
                    if p.pos == buf.len() {
                        return Err(Error::format("Incomplete linearized xref"));
                    }
                    Ok(p.pos)
                })?;
                let mut index = Index {
                    base,
                    end,
                    ..Index::default()
                };
                index.section(&doc.input, offset + skip, control)?;
                let id = (info.first_page_object, 0);
                if !index.entries.contains_key(&id.0) {
                    return Err(Error::format("Missing first page hint"));
                }
                let dir =
                    Directory::load(&doc.input, index, Some(info.page_count as usize), control)?;
                Ok((info.first_page_index as usize, id, dir))
            })();
            match first {
                Ok(f) => doc.first = Some(f),
                Err(e) if matches!(e.status, Status::Format | Status::Unsupported) => {}
                Err(e) => return Err(e),
            }
        }
        let count = if let Some((_, _, dir)) = &doc.first {
            dir.count
        } else {
            match doc.directory(control) {
                Ok(dir) => dir.count,
                Err(e) if e.status == Status::Unsupported => doc.materialize(control)?.page_count(),
                Err(e) => return Err(e),
            }
        };
        doc.options.password = None;
        doc.entries = (0..count).map(|_| OnceLock::new()).collect();
        poll_control(control, Stage::Read, 1, 1)?;
        Ok(doc)
    }
    /// Open a borrowed source with explicit transport settings.
    pub fn borrowed(
        source: &'a dyn ByteSource,
        title: impl Into<String>,
        options: &PdfOpenOptions,
        config: PdfSourceOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::open(Arc::new(Borrowed(source)), title, options, config, control)
    }
    fn directory(&self, control: Option<&Control<'_>>) -> Result<&Directory> {
        if let Some(dir) = self.directory.get() {
            return Ok(dir);
        }
        let index = Index::tail(&self.input, self.base, control)?;
        let dir = Directory::load(&self.input, index, None, control)?;
        if !self.entries.is_empty() && dir.count != self.entries.len() {
            return Err(Error::format("Linearization page count mismatch"));
        }
        Ok(self.directory.get_or_init(|| dir))
    }
    // Snapshots already have a validated page directory. Keep the caller's
    // rendering mode on every projection without reparsing the entire source
    // or running file recovery on a synthetic one-page PDF.
    fn open_projection(
        &self,
        bytes: Vec<u8>,
        title: String,
        control: Option<&Control<'_>>,
    ) -> Result<PdfDocument> {
        let mut doc = PdfDocument::open_bytes_with_title(bytes, title, &self.options, control)?;
        doc.native_reader = self.native_reader;
        Ok(doc)
    }

    /// Load the complete document for operations spanning arbitrary object graphs.
    /// Only a successful load is retained. I/O and cancellation can be retried.
    pub fn materialize(&self, control: Option<&Control<'_>>) -> Result<&PdfDocument> {
        check_cancelled(control)?;
        if let Some(doc) = self.full.get() {
            return Ok(doc);
        }
        let mut data = Vec::new();
        self.input.append(&mut data, 0, self.input.len, control)?;
        let doc = self.open_projection(data, self.title.clone(), control)?;
        if !self.entries.is_empty() && doc.page_count() != self.entries.len() {
            return Err(Error::format("PDF page count mismatch"));
        }
        self.apply_layers(&doc)?;
        Ok(self.full.get_or_init(|| doc))
    }
    /// Whether the full file is currently retained.
    pub fn is_materialized(&self) -> bool {
        self.full.get().is_some()
    }
    /// Security metadata, parsed on open for encrypted files.
    pub fn security_info(&self) -> PdfSecurityInfo {
        self.full
            .get()
            .map(PdfDocument::security_info)
            .unwrap_or_default()
    }
    fn entry(&self, page: usize, control: Option<&Control<'_>>) -> Result<(&Directory, &Entry)> {
        let cell = self
            .entries
            .get(page)
            .ok_or_else(|| Error::argument("PDF page is out of range"))?;
        let first = self.first.as_ref().filter(|(p, _, _)| *p == page);
        let dir = match first {
            Some((_, _, dir)) => dir,
            None => self.directory(control)?,
        };
        if let Some(entry) = cell.get() {
            return Ok((dir, entry));
        }
        let (id, dict) = match first {
            Some((_, id, _)) => (*id, dir.index.dictionary(&self.input, *id, control)?),
            None => dir.locate(&self.input, page, control)?,
        };
        let data = dir.snapshot(&self.input, id, &dict, Projection::Geometry, control)?;
        let pdf =
            hayro_syntax::Pdf::new(data).map_err(|_| Error::format("Invalid PDF page geometry"))?;
        let raw = pdf
            .pages()
            .first()
            .ok_or_else(|| Error::format("Invalid PDF page"))?;
        let geometry = crate::extract_page_geometry(raw)?;
        let info = FixedPage {
            id: format!("page-{}", page + 1),
            label: String::new(),
            geometry,
        };
        Ok((
            dir,
            cell.get_or_init(|| Entry {
                id,
                dict,
                page: info,
            }),
        ))
    }
    /// Retrieve one page descriptor, polling cancellation during source reads.
    pub fn page_at_with_control(
        &self,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<FixedPage> {
        check_cancelled(control)?;
        if let Some(doc) = self.full.get() {
            return doc.page_at(page);
        }
        let (dir, entry) = self.entry(page, control)?;
        let mut item = entry.page.clone();
        if dir.catalog.contains(b"PageLabels") {
            if self.labels.get().is_none() {
                let snapshot = self.auxiliary(page, Projection::Labels, control)?;
                let mut labels = vec![String::new(); self.page_count()];
                crate::labels::apply_strings(
                    snapshot.pdf.xref(),
                    &mut labels,
                    self.title.len(),
                    control,
                )?;
                self.labels.get_or_init(|| labels);
            }
            if let Some(labels) = self.labels.get() {
                item.label.clone_from(&labels[page]);
            }
        }
        Ok(item)
    }
    fn auxiliary(
        &self,
        page: usize,
        projection: Projection,
        control: Option<&Control<'_>>,
    ) -> Result<PdfDocument> {
        check_cancelled(control)?;
        let (_, entry) = self.entry(page, control)?;
        let bytes = self.directory(control)?.snapshot(
            &self.input,
            entry.id,
            &entry.dict,
            projection,
            control,
        )?;
        self.open_projection(bytes, String::new(), control)
    }
    fn page_index(&self, control: Option<&Control<'_>>) -> Result<&PageIndex> {
        if let Some(index) = self.page_index.get() {
            return Ok(index);
        }
        let index = self.directory(control)?.page_index(&self.input, control)?;
        Ok(self.page_index.get_or_init(|| index))
    }
    fn layer_document(&self, control: Option<&Control<'_>>) -> Result<&PdfDocument> {
        check_cancelled(control)?;
        if let Some(full) = self.full.get() {
            return Ok(full);
        }
        if let Some(doc) = self.layers.get() {
            return Ok(doc);
        }
        let doc = self.auxiliary(0, Projection::Layers, control)?;
        Ok(self.layers.get_or_init(|| doc))
    }
    fn apply_layers(&self, doc: &PdfDocument) -> Result<()> {
        let Some(layers) = self.layers.get() else {
            return Ok(());
        };
        let poisoned = || Error::format("PDF layer lock poisoned");
        let source = layers.ocg.lock().map_err(|_| poisoned())?;
        if source.revision != 0 {
            let mut target = doc.ocg.lock().map_err(|_| poisoned())?;
            if source.revision != target.revision {
                target.loaded = true;
                target.snapshot.clone_from(&source.snapshot);
                target.view.clone_from(&source.view);
                target.revision = source.revision;
                target.overlay = None;
            }
        }
        Ok(())
    }
    fn with_page<T>(
        &self,
        page: usize,
        control: Option<&Control<'_>>,
        run: impl FnOnce(&PdfDocument, usize) -> Result<T>,
    ) -> Result<T> {
        check_cancelled(control)?;
        if let Some(doc) = self.full.get() {
            return run(doc, page);
        }
        let lock = || {
            self.recent
                .lock()
                .map_err(|_| Error::io("PDF page cache lock poisoned"))
        };
        let cached = lock()?
            .as_ref()
            .filter(|(p, _)| *p == page)
            .map(|(_, d)| d.clone());
        let doc = if let Some(cached) = cached {
            cached
        } else {
            let (dir, entry) = self.entry(page, control)?;
            let bytes = dir.snapshot(
                &self.input,
                entry.id,
                &entry.dict,
                Projection::Content,
                control,
            )?;
            let doc = Arc::new(self.open_projection(bytes, String::new(), control)?);
            *lock()? = Some((page, doc.clone()));
            doc
        };
        self.apply_layers(&doc)?;
        run(&doc, 0)
    }
    /// Retained input chunks, page slots and materialized PDF files. Does
    /// not include memory owned by the host or the renderer internals.
    pub fn memory_size(&self) -> usize {
        let chunks = self.input.cache.lock().map_or(0, |cache| {
            cache.entries.values().map(|(_, b)| b.len()).sum::<usize>()
        });
        let recent = self
            .recent
            .lock()
            .map_or(0, |p| p.as_ref().map_or(0, |(_, p)| p.memory_size()));
        size_of::<Self>()
            + self.title.capacity()
            + self.entries.capacity() * size_of::<OnceLock<Entry>>()
            + chunks
            + recent
            + self.full.get().map_or(0, PdfDocument::memory_size)
            + self.layers.get().map_or(0, PdfDocument::memory_size)
    }
    /// Stream drawing commands from the requested page's range snapshot.
    pub fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        device: &mut dyn crate::renderer::PdfDevice,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.with_page(page, control, |doc, i| doc.draw(i, matrix, device, control))
    }

    /// PDF specification version from the file header.
    pub fn pdf_version(&self) -> &'static str {
        self.version
    }

    /// Check for the optional-content configuration in the catalog.
    pub fn has_optional_content_groups(&self) -> bool {
        if let Some(doc) = self.full.get() {
            return doc.has_optional_content_groups();
        }
        self.directory
            .get()
            .or_else(|| self.first.as_ref().map(|(_, _, dir)| dir))
            .is_some_and(|dir| {
                dir.catalog
                    .get(b"OCProperties")
                    .is_some_and(|v| !v.is_null())
            })
    }

    // The authenticated eager fallback is authoritative when present.
    // A sparse catalog without the entry proves that no descendant data
    // exists, even for a file much larger than the eager byte limit.
    fn catalog_absent(&self, key: &[u8], control: Option<&Control<'_>>) -> Result<bool> {
        check_cancelled(control)?;
        if self.full.get().is_some() {
            return Ok(false);
        }
        let dir = self
            .directory
            .get()
            .or_else(|| self.first.as_ref().map(|(_, _, dir)| dir));
        Ok(dir.is_some_and(|dir| !dir.catalog.contains(key)))
    }
    /// Load form fields. Form widgets may refer to any page in the original file.
    pub fn forms(
        &self,
        options: Option<&crate::PdfFormOptions>,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<crate::PdfFormField>> {
        options.copied().unwrap_or_default().normalized()?;
        if self.catalog_absent(b"AcroForm", control)? {
            return Ok(Vec::new());
        }
        self.materialize(control)?.forms(options, control)
    }
    /// Load XFA dataset leaves from the complete authenticated document.
    pub fn xfa(&self, control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        if self.catalog_absent(b"AcroForm", control)? {
            return Ok(Vec::new());
        }
        self.materialize(control)?.xfa(control)
    }
    /// Load the full XFA layout, including widget-to-page bindings.
    pub fn xfa_layout(&self, control: Option<&Control<'_>>) -> Result<Vec<crate::PdfXfaField>> {
        if self.catalog_absent(b"AcroForm", control)? {
            return Ok(Vec::new());
        }
        self.materialize(control)?.xfa_layout(control)
    }
    /// Preview XFA edits against the complete document.
    pub fn xfa_preview(
        &self,
        changes: &[crate::PdfFormChange],
        control: Option<&Control<'_>>,
    ) -> Result<Vec<crate::PdfXfaField>> {
        self.materialize(control)?.xfa_preview(changes, control)
    }
    /// Read signature fields using original document offsets.
    pub fn signatures(
        &self,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<crate::PdfSignatureInfo>> {
        if self.catalog_absent(b"AcroForm", control)? {
            return Ok(Vec::new());
        }
        self.materialize(control)?.signatures(control)
    }
    /// Verify the original document using host-selected local trust policy.
    pub fn verify_signature(
        &self,
        index: usize,
        policy: Option<&crate::PdfTrustOptions>,
        control: Option<&Control<'_>>,
    ) -> Result<crate::PdfSignatureReport> {
        self.materialize(control)?
            .verify_signature(index, policy, control)
    }
    /// Read outline bookmarks from the original page tree.
    pub fn outlines(&self, control: Option<&Control<'_>>) -> Result<Vec<NavigationItem>> {
        if let Some(doc) = self.full.get() {
            return doc.outlines(control);
        }
        let doc = self.auxiliary(0, Projection::Navigation, control)?;
        crate::navigation::read_outlines(doc.pdf.xref(), self.page_index(control)?, control)
    }
    /// Visit Python bookmark entries with the original source page indexes.
    pub fn visit_bookmarks(
        &self,
        sink: impl FnMut(&str, usize, Option<usize>) -> bool,
    ) -> Result<()> {
        if let Some(doc) = self.full.get() {
            return doc.visit_bookmarks(sink);
        }
        let doc = self.auxiliary(0, Projection::Navigation, None)?;
        doc.visit_indexed_bookmarks(self.page_index(None)?, sink)
    }
    /// Read tagged navigation and outline bookmarks.
    pub fn navigation(
        &self,
        control: Option<&Control<'_>>,
    ) -> Result<(Vec<NavigationItem>, Vec<McidRef>)> {
        if let Some(doc) = self.full.get() {
            return doc.navigation(control);
        }
        let doc = self.auxiliary(0, Projection::Navigation, control)?;
        crate::navigation::read_navigation(doc.pdf.xref(), self.page_index(control)?, control)
    }
    /// Read optional-content groups.
    pub fn ocgs(&self, control: Option<&Control<'_>>) -> Result<Vec<crate::OcgItem>> {
        if self.catalog_absent(b"OCProperties", control)? {
            return Ok(Vec::new());
        }
        self.layer_document(control)?.ocgs(control)
    }
    /// Change optional-content visibility for subsequent renders.
    pub fn set_layer_visibility(
        &self,
        id: u32,
        visible: i32,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.layer_document(control)?
            .set_layer_visibility(id, visible, control)
    }
    /// Read the current visibility of an optional-content group.
    pub fn layer_visibility(&self, id: u32) -> Result<bool> {
        self.layer_document(None)?.layer_visibility(id)
    }
}

impl FixedDocument for PdfSourceDocument<'_> {
    fn title(&self) -> &str {
        &self.title
    }
    fn page_count(&self) -> usize {
        self.entries.len()
    }
    fn page_at(&self, page: usize) -> Result<FixedPage> {
        self.page_at_with_control(page, None)
    }
    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.with_page(page, control, |doc, p| {
            doc.render(p, scale, options, control)
        })
    }
    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.with_page(page, control, |doc, p| {
            doc.render_tile(p, scale, tile, options, control)
        })
    }
    fn load_text(&self, page: usize, control: Option<&Control<'_>>) -> Result<FixedText> {
        self.with_page(page, control, |doc, p| doc.load_text(p, control))
    }
    fn load_metadata(&self, control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        if let Some(doc) = self.full.get() {
            return doc.load_metadata(control);
        }
        self.auxiliary(0, Projection::Metadata, control)?
            .load_metadata(control)
    }
    fn load_annotations(
        &self,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        check_cancelled(control)?;
        if let Some(doc) = self.full.get() {
            return doc.load_annotations(page, control);
        }
        if !self.entry(page, control)?.1.dict.contains(b"Annots") {
            return Ok(Vec::new());
        }
        let doc = self.auxiliary(page, Projection::Annotations, control)?;
        self.apply_layers(&doc)?;
        doc.annotations_with_index(0, self.page_index(control)?, control)
    }
}
