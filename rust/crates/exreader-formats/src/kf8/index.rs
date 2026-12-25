// SPDX-License-Identifier: MIT

//! Lazy KF8 directory and random access to PalmDOC record spans.

use super::{
    AssetSource, BookEntry, IndexItem, SourcePart, add_book_resource, build_kf8_navigation,
    connect_assets, read_index, resolve_position_uri,
};
use crate::huff::{HuffDecoder, be16, be32, decode_palmdoc_limited};
use crate::mobi::{decode_mobi_title, mobi_header_size, parse_mobi_metadata, strip_trailer};
use crate::navigation::parse_epub_navigation;
use crate::xml::parse_xml_chapter;
use exreader_core::document::{
    Chapter, DocNavigation, Document, MAX_CHAPTERS, MAX_RESOURCE_BYTES, MAX_RESOURCES, NodeKind,
    local_name,
};
use exreader_core::error::{Control, Error, Format, Limits, Result, check_cancelled};
use exreader_core::source::{ByteSource, read_exact_at};
use std::ops::Range;
use std::sync::{Arc, Mutex};

struct Records {
    source: Arc<dyn ByteSource>,
    offsets: Vec<usize>,
    base: usize,
    shared: Range<usize>,
}
impl Records {
    fn open(source: Arc<dyn ByteSource>, control: Option<&Control<'_>>) -> Result<Self> {
        let size = source.size();
        if size > Limits::MAX_INPUT {
            return Err(Error::limit("MOBI exceeds input limit"));
        }
        if size < 94 {
            return Err(Error::format("Missing MOBI header"));
        }
        let mut header = [0u8; 78];
        read_exact_at(&*source, 0, &mut header, control)?;
        let count = usize::from(be16(&header, 76));
        let first = 78 + 8 * count;
        if &header[60..68] != b"BOOKMOBI" || count < 2 || first > size as usize {
            return Err(Error::format("Invalid MOBI directory"));
        }
        let mut entries = vec![0; 8 * count];
        read_exact_at(&*source, 78, &mut entries, control)?;
        let mut offsets = Vec::with_capacity(count + 1);
        let mut previous = first;
        for entry in entries.as_chunks::<8>().0 {
            let offset = be32(entry, 0) as usize;
            if offset < previous || offset > size as usize {
                return Err(Error::format("Invalid MOBI record offset"));
            }
            offsets.push(offset);
            previous = offset;
        }
        offsets.push(size as usize);
        Ok(Self {
            source,
            offsets,
            base: 0,
            shared: 0..0,
        })
    }
    fn count(&self) -> usize {
        self.offsets.len() - 1 - self.base
    }
    fn read_absolute(&self, record: usize, control: Option<&Control<'_>>) -> Result<Vec<u8>> {
        let bounds = self
            .offsets
            .get(record..)
            .and_then(|s| s.get(..2))
            .ok_or_else(|| Error::format("Invalid MOBI record number"))?;
        let size = bounds[1] - bounds[0];
        if size > MAX_RESOURCE_BYTES {
            return Err(Error::limit("MOBI record exceeds resource limit"));
        }
        let mut out = vec![0; size];
        read_exact_at(&*self.source, bounds[0] as u64, &mut out, control)?;
        Ok(out)
    }
    fn read(&self, record: usize, control: Option<&Control<'_>>) -> Result<Vec<u8>> {
        if record >= self.count() {
            return Err(Error::format("Invalid KF8 record number"));
        }
        self.read_absolute(self.base + record, control)
    }
}

struct Section {
    skeleton: BookEntry,
    fragments: Range<usize>,
}

/// A seekable KF8 package. Opening validates the section directory and authored
/// navigation. Loading a section decodes only its record span and linked assets.
pub struct Kf8Index {
    records: Records,
    header: Vec<u8>,
    directory: Arc<Document>,
    flows: Vec<Range<usize>>,
    sections: Vec<Section>,
    fragments: Vec<IndexItem>,
    parts: Vec<SourcePart>,
    // End offsets for records whose decoded lengths have been observed.
    offsets: Mutex<Vec<usize>>,
}

impl Kf8Index {
    /// Read the directory and INDX/CNCX tables. A legacy, non-hybrid MOBI
    /// returns None so that the caller can use the classic HTML parser.
    pub fn open(
        source: Arc<dyn ByteSource>,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Self>> {
        check_cancelled(control)?;
        let mut records = Records::open(source, control)?;
        let initial = records.read(0, control)?;
        if initial.len() >= 16 && be16(&initial, 12) != 0 {
            return Err(Error::unsupported(
                "MOBI_DRM: encrypted text records are unsupported",
            ));
        }
        let size =
            mobi_header_size(&initial).ok_or_else(|| Error::format("Invalid MOBI header"))?;
        let meta = parse_mobi_metadata(&initial, size)?;
        let mut title = meta
            .title
            .map(|raw| decode_mobi_title(raw, be32(&initial, 28)))
            .transpose()?;
        let mut metadata = meta.metadata;
        let header = if be32(&initial, 36) < 8 {
            if meta.boundary == u32::MAX {
                return Ok(None);
            }
            let bound = meta.boundary as usize;
            let legacy = usize::from(be16(&initial, 8));
            if legacy == 0
                || bound <= legacy + 1
                || bound >= records.count()
                || records.read(bound - 1, control)? != b"BOUNDARY"
            {
                return Err(Error::format("Invalid hybrid MOBI boundary"));
            }
            let image = be32(&initial, 108);
            if image != u32::MAX {
                if image as usize <= legacy || image as usize >= bound {
                    return Err(Error::format("Invalid MOBI shared records"));
                }
                records.shared = image as usize..bound - 1;
            }
            records.base = bound;
            let h = records.read(0, control)?;
            let size =
                mobi_header_size(&h).ok_or_else(|| Error::format("Invalid hybrid KF8 header"))?;
            let extra = parse_mobi_metadata(&h, size)?;
            if let Some(raw) = extra.title {
                title = Some(decode_mobi_title(raw, be32(&h, 28))?);
            }
            if !extra.metadata.is_empty() {
                metadata = extra.metadata;
            }
            h
        } else {
            initial
        };
        let h = &header;
        if h.len() < 264
            || be32(h, 20) < 248
            || be32(h, 36) != 8
            || be32(h, 28) != 65001
            || !matches!(be16(h, 0), 1 | 2 | 0x4448)
        {
            return Err(Error::format("Invalid KF8 text header"));
        }
        let count = usize::from(be16(h, 8));
        let declared = be32(h, 4) as usize;
        let record_size = usize::from(be16(h, 10));
        if count == 0
            || count >= records.count()
            || declared == 0
            || declared > Limits::MAX_TEXT
            || record_size == 0
        {
            return Err(Error::format("Invalid KF8 record layout"));
        }
        let flows = Self::flow_directory(&records, h, declared, control)?;
        if flows.last().unwrap().end > count * record_size {
            return Err(Error::format("Invalid KF8 text extent"));
        }
        let flow_size = flows[0].end;
        let mut tables = vec![Vec::new(); records.count()];
        for field in [244, 248, 252, 260] {
            let first = be32(h, field);
            if first == u32::MAX {
                continue;
            }
            let first = first as usize;
            if first <= count || first >= tables.len() {
                return Err(Error::format("KF8 table outside index records"));
            }
            let root = records.read(first, control)?;
            if root.len() < 56 {
                return Err(Error::format("Truncated KF8 index table"));
            }
            let last = first + be32(&root, 24) as usize + be32(&root, 52) as usize;
            if last >= tables.len() {
                return Err(Error::format("KF8 index outside directory"));
            }
            tables[first] = root;
            for (i, slot) in tables.iter_mut().enumerate().take(last + 1).skip(first + 1) {
                if slot.is_empty() {
                    *slot = records.read(i, control)?;
                }
            }
        }
        let refs: Vec<_> = tables.iter().map(Vec::as_slice).collect();
        let skeleton = be32(h, 252);
        let fragment = be32(h, 248);
        let skeletons = if skeleton == u32::MAX {
            if fragment != u32::MAX || flow_size > 256 * 1024 {
                return Err(Error::unsupported(
                    "Large or fragmented KF8 flow has no skeleton index",
                ));
            }
            vec![IndexItem::Book(BookEntry {
                length: flow_size as u32,
                ..BookEntry::default()
            })]
        } else {
            read_index(&refs, skeleton as usize, 0)?
        };
        if skeletons.is_empty() || skeletons.len() > MAX_CHAPTERS {
            return Err(Error::format("Invalid KF8 skeleton count"));
        }
        let fragments = if fragment == u32::MAX {
            Vec::new()
        } else {
            read_index(&refs, fragment as usize, 1)?
        };
        let mut doc = Document::new_empty(Format::Mobi);
        doc.title = title.unwrap_or_default();
        doc.metadata = metadata;
        doc.language = doc
            .metadata
            .iter()
            .find(|m| m.key == "language")
            .map(|m| m.value.clone());
        doc.push_node(None, None, NodeKind::Document, None, None)?;
        let mut sections = Vec::with_capacity(skeletons.len());
        let mut parts = Vec::with_capacity(skeletons.len());
        let mut next = 0usize;
        let mut previous_end = 0;
        for (i, s) in skeletons.iter().enumerate() {
            let skeleton = *s.as_book();
            let start = skeleton.start as usize;
            let mut length = skeleton.length as usize;
            let stop = next + skeleton.fragments as usize;
            if start < previous_end || start + length > flow_size || stop > fragments.len() {
                return Err(Error::format("Invalid KF8 section interval"));
            }
            for item in &fragments[next..stop] {
                let entry = item.as_book();
                if entry.file as usize != i
                    || !(start..=start + length).contains(&(entry.label as usize))
                {
                    return Err(Error::format("Invalid KF8 section fragment"));
                }
                length += entry.length as usize;
                if start + length > flow_size {
                    return Err(Error::format("KF8 fragment exceeds text extent"));
                }
            }
            previous_end = start + length;
            sections.push(Section {
                skeleton,
                fragments: next..stop,
            });
            next = stop;
            parts.push(SourcePart {
                start,
                length,
                first: None,
                count: 0,
            });
            let path = format!("part{i:04}.xhtml");
            let resource = add_book_resource(&mut doc, &path, "application/xhtml+xml", Vec::new())?;
            doc.resources[resource].data = None;
            let root = doc.push_node(Some(0), Some(i), NodeKind::Chapter, None, None)?;
            doc.chapters.push(Chapter {
                id: path.clone(),
                path,
                root,
                resource: Some(resource),
                in_spine: true,
                linear: true,
            });
        }
        if next != fragments.len() {
            return Err(Error::format("Unreferenced KF8 fragments"));
        }
        build_kf8_navigation(
            &mut doc,
            &[],
            &parts,
            &fragments,
            &refs,
            be32(h, 244),
            be32(h, 260),
        )?;
        if doc.has_ncx {
            doc.navigation = parse_epub_navigation(&doc)?;
        }
        check_cancelled(control)?;
        Ok(Some(Self {
            records,
            header,
            directory: Arc::new(doc),
            flows,
            sections,
            fragments,
            parts,
            offsets: Mutex::new(vec![0]),
        }))
    }

    fn flow_directory(
        records: &Records,
        h: &[u8],
        declared: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<Range<usize>>> {
        let count = be32(h, 196) as usize;
        if count > MAX_RESOURCES {
            return Err(Error::limit("KF8 flow limit exceeded"));
        }
        if count <= 1 {
            return Ok(std::iter::once(0..declared).collect());
        }
        let data = records.read(be32(h, 192) as usize, control)?;
        if data.len() < 12 + 8 * count
            || &data[..4] != b"FDST"
            || be32(&data, 4) != 12
            || be32(&data, 8) as usize != count
        {
            return Err(Error::format("Invalid KF8 FDST"));
        }
        let mut end = 0;
        let mut flows = Vec::with_capacity(count);
        for i in 0..count {
            let start = be32(&data, 12 + i * 8) as usize;
            let stop = be32(&data, 16 + i * 8) as usize;
            if start != end || stop < start || stop > Limits::MAX_TEXT {
                return Err(Error::format("Invalid KF8 flow interval"));
            }
            end = stop;
            flows.push(start..stop);
        }
        if declared != flows[0].end && declared != end {
            return Err(Error::format("KF8 FDST and text length differ"));
        }
        Ok(flows)
    }

    /// Package information and chapter order, without any chapter text.
    pub fn document(&self) -> Arc<Document> {
        Arc::clone(&self.directory)
    }

    /// Authored KF8 navigation for a publication. The export NCX adds a
    /// synthetic chapter list to guide-only books and assigns play orders.
    /// Neither is present in the source navigation records.
    pub fn publication_navigation(&self) -> Vec<DocNavigation> {
        let has_toc = be32(&self.header, 244) != u32::MAX;
        self.directory
            .navigation()
            .iter()
            .filter(|entry| has_toc || entry.role != "toc")
            .cloned()
            .map(|mut entry| {
                entry.base.clear();
                entry.play_order = None;
                entry
            })
            .collect()
    }

    fn read_range(&self, range: Range<usize>, control: Option<&Control<'_>>) -> Result<Vec<u8>> {
        if range.start > range.end || range.end > self.flows.last().map_or(0, |r| r.end) {
            return Err(Error::format("Invalid KF8 record range"));
        }
        if range.len() > MAX_RESOURCE_BYTES {
            return Err(Error::limit("KF8 section exceeds resource limit"));
        }
        let count = usize::from(be16(&self.header, 8));
        let maximum = usize::from(be16(&self.header, 10));
        let compression = be16(&self.header, 0);
        let flags = if be32(&self.header, 104) >= 5 {
            u32::from(be16(&self.header, 242))
        } else {
            0
        };
        let mut dictionaries = Vec::new();
        if compression == 0x4448 {
            let first = be32(&self.header, 112) as usize;
            let size = be32(&self.header, 116) as usize;
            if first <= count || size < 2 || first + size > self.records.count() {
                return Err(Error::format("Invalid HUFF record directory"));
            }
            for number in first..first + size {
                dictionaries.push(self.records.read(number, control)?);
            }
        }
        let refs: Vec<_> = dictionaries.iter().map(Vec::as_slice).collect();
        let mut huff = if refs.is_empty() {
            None
        } else {
            Some(HuffDecoder::open(&refs)?)
        };
        let mut out = Vec::with_capacity(range.len());
        // Do not hold the offset lock during a host read. Concurrent readers
        // may race to establish the same immutable record boundary.
        let (mut number, mut at) = {
            let offsets = self
                .offsets
                .lock()
                .map_err(|_| Error::io("KF8 offset lock poisoned"))?;
            let number = offsets.partition_point(|&n| n <= range.start);
            (number, offsets[number - 1])
        };
        let mut decoded = Vec::new();
        while at < range.end {
            if number > count {
                return Err(Error::format(
                    "KF8_RECORD_LENGTH: truncated KF8 text records",
                ));
            }
            let record = self.records.read(number, control)?;
            let body = strip_trailer(&record, flags)?;
            decoded.clear();
            let chunk = match compression {
                1 => body,
                2 => {
                    decode_palmdoc_limited(body, &mut decoded, maximum)?;
                    &decoded
                }
                _ => {
                    huff.as_mut()
                        .unwrap()
                        .decode_record_limited(body, &mut decoded, maximum)?;
                    &decoded
                }
            };
            let end = at + chunk.len();
            if chunk.is_empty()
                || chunk.len() > maximum
                || end > Limits::MAX_TEXT
                || (number == count && end != self.flows.last().unwrap().end)
            {
                return Err(Error::format(format!(
                    "KF8_RECORD_LENGTH: invalid decoded record length {} for record {number}",
                    chunk.len()
                )));
            }
            {
                let mut offsets = self
                    .offsets
                    .lock()
                    .map_err(|_| Error::io("KF8 offset lock poisoned"))?;
                if offsets.len() == number {
                    offsets.push(end);
                } else if offsets.get(number) != Some(&end) {
                    return Err(Error::format("KF8 source changed during decoding"));
                }
            }
            if end > range.start {
                out.extend_from_slice(
                    &chunk[range.start.saturating_sub(at)..range.end.min(end) - at],
                );
            }
            at = end;
            number += 1;
        }
        Ok(out)
    }

    /// Reconstruct and parse one skeleton, its fragments, and referenced assets.
    pub fn load_part(&self, which: usize, control: Option<&Control<'_>>) -> Result<Document> {
        self.load_with_images(which, control, false)
    }

    /// Load a reader-facing part, rejecting composed SVG bitmap references
    /// that the built-in image decoder cannot resolve.
    pub fn load_readable_part(
        &self,
        which: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Document> {
        self.load_with_images(which, control, true)
    }

    fn load_with_images(
        &self,
        which: usize,
        control: Option<&Control<'_>>,
        require_renderable_images: bool,
    ) -> Result<Document> {
        check_cancelled(control)?;
        let section = self
            .sections
            .get(which)
            .ok_or_else(|| Error::argument("Unknown KF8 part"))?;
        let info = &self.parts[which];
        let raw = self.read_range(info.start..info.start + info.length, control)?;
        let mut part = Vec::with_capacity(info.length);
        let mut cursor = section.skeleton.length as usize;
        part.extend_from_slice(&raw[..cursor]);
        let mut work = 0;
        for item in &self.fragments[section.fragments.clone()] {
            check_cancelled(control)?;
            let entry = item.as_book();
            let insert = entry.label as usize - info.start;
            work += part.len() - insert;
            if work > Limits::MAX_INPUT as usize * 2 {
                return Err(Error::limit("KF8 fragment insertion exceeds work budget"));
            }
            let stop = cursor + entry.length as usize;
            part.splice(insert..insert, raw[cursor..stop].iter().copied());
            cursor = stop;
        }
        drop(raw);
        let mut doc = Document::new_empty(Format::Mobi);
        doc.title.clone_from(&self.directory.title);
        doc.language.clone_from(&self.directory.language);
        doc.metadata.clone_from(&self.directory.metadata);
        for i in 1..self.flows.len() {
            let idx = add_book_resource(
                &mut doc,
                &format!("flow{i:04}.bin"),
                "application/octet-stream",
                Vec::new(),
            )?;
            doc.resources[idx].data = None;
        }
        let idx = add_book_resource(
            &mut doc,
            &self.directory.chapters[which].path,
            "application/xhtml+xml",
            Vec::new(),
        )?;
        let mut positions = Vec::new();
        parse_xml_chapter(
            &mut doc,
            &part,
            idx,
            true,
            true,
            "html",
            Some(&mut |offset, node| {
                positions.push((node, offset));
                Ok(())
            }),
        )?;
        doc.resources[idx].data = Some(part);
        for (node, offset) in positions {
            doc.nodes[node].set_attribute("data-exr-kf8-offset", offset.to_string())?;
        }
        for node in &mut doc.nodes {
            for attr in &mut node.attributes {
                if local_name(&attr.name) == "href"
                    && let Some(target) = resolve_position_uri(
                        &self.directory,
                        &[],
                        &self.parts,
                        &self.fragments,
                        &attr.value,
                    )?
                {
                    attr.value = target;
                }
            }
        }
        let mut records = vec![&[][..]; self.records.count()];
        records[0] = &self.header;
        let shared = vec![&[][..]; self.records.shared.len()];
        let source = Assets {
            book: self,
            control,
        };
        connect_assets(
            &mut doc,
            &records,
            &shared,
            self.flows.len(),
            Some(&source),
            require_renderable_images,
        )?;
        doc.finish_projection()?;
        check_cancelled(control)?;
        if doc.text.is_empty() && !doc.nodes.iter().any(|n| n.kind == NodeKind::Image) {
            return Err(Error::format(
                "KF8_EMPTY_SECTION: reconstructed section has no text or images",
            ));
        }
        Ok(doc)
    }
}

struct Assets<'a> {
    book: &'a Kf8Index,
    control: Option<&'a Control<'a>>,
}
impl AssetSource for Assets<'_> {
    fn asset(&self, slot: usize) -> Result<Vec<u8>> {
        let records = &self.book.records;
        if slot < records.shared.len() {
            records.read_absolute(records.shared.start + slot, self.control)
        } else {
            records.read(slot - records.shared.len(), self.control)
        }
    }
    fn flow(&self, number: usize) -> Result<Vec<u8>> {
        let range = self
            .book
            .flows
            .get(number)
            .ok_or_else(|| Error::format("Invalid KF8 flow number"))?;
        self.book.read_range(range.clone(), self.control)
    }
}
