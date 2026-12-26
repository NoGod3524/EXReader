// SPDX-License-Identifier: MIT

//! EPUB 2 & EPUB 3 package ingestion, chapter loading, cover detection,
//! rendition parsing, navigation, media overlays, and strict OCF validation
//! mirroring `src/formats.c`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Seek};
use std::sync::Arc;

use exreader_core::cfi::CfiPoint;
use exreader_core::document::{
    Chapter, Document, MAX_CHAPTERS, MAX_RESOURCE_BYTES, MAX_RESOURCES, NodeKind, PartLoader,
    Rendition, Resource, ResourceLoader, SpreadSide, TocEntry, XLINK_NS, parse_viewport,
};
use exreader_core::error::{Control, Error, Format, Limits, Result, check_cancelled};
use exreader_core::source::ByteSource;
use exreader_core::text::{Direction, MetadataEntry, has_token, resolve_path, resolve_path_zip_nl};
use roxmltree::Document as XmlDoc;

use crate::archive::{
    ArchiveBacking, BackingReader, ByteSourceReader, ZipResourceLoader, has_zip_member, open_zip,
    open_zip_reader, read_zip_member, read_zip_member_reader, stream_zip_member_reader,
};
use crate::chapter::{ChapterSource, SliceChapterSource, ZipChapterSource};
use crate::lcp::{LcpContext, open_lcp};
use crate::media::scan_media;
use crate::media_overlay::{parse_media_overlay_for_part, parse_media_overlays};
use crate::navigation::parse_epub_navigation_with_control;
use crate::xml::{
    decode_xml_bytes, parse_xml, parse_xml_chapter, parse_xml_memory_tree, xml_child_text,
};

const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const DCTERMS_PREFIX: &str = "http://purl.org/dc/terms/";

struct EpubPartLoader {
    directory: zip::ZipArchive<BackingReader>,
    lcp: Option<Arc<LcpContext>>,
    parts: Vec<Option<(String, String)>>,
}

impl PartLoader for EpubPartLoader {
    fn load_part(&self, part: usize, control: Option<&Control<'_>>) -> Result<Document> {
        check_cancelled(control)?;
        let (id, path) = self
            .parts
            .get(part)
            .ok_or_else(|| Error::argument("Part is outside the publication"))?
            .as_ref()
            .ok_or_else(|| Error::format("EPUB chapter resource is missing"))?;
        let mut zip = self.directory.clone();
        let mut expanded = 0usize;
        let ch_bytes = read_epub_member(
            &mut zip,
            path,
            MAX_RESOURCE_BYTES,
            &mut expanded,
            Limits::MAX_INPUT as usize,
            self.lcp.as_deref(),
        )?;
        check_cancelled(control)?;
        let mut doc = Document::new_empty(Format::Epub);
        doc.resources.push(Resource {
            id: id.clone(),
            path: path.clone(),
            media_type: "application/xhtml+xml".to_owned(),
            properties: String::new(),
            data: None,
        });
        parse_xml_chapter(&mut doc, &ch_bytes, 0, true, true, "html", None)?;
        drop(ch_bytes);
        doc.finish_projection()?;
        check_cancelled(control)?;
        Ok(doc)
    }
}

/// Lazily indexed EPUB package retaining only the compressed archive and OPF
/// directory. Chapter bodies are decompressed and parsed only by [`Self::load_part`].
pub struct EpubIndex {
    doc: Document,
    backing: ArchiveBacking,
    directory: zip::ZipArchive<BackingReader>,
    lcp: Option<Arc<LcpContext>>,
    archive_size: u64,
}

impl std::fmt::Debug for EpubIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EpubIndex")
            .field("title", &self.doc.title)
            .field("chapters", &self.doc.chapters.len())
            .field("resources", &self.doc.resources.len())
            .field("archive_size", &self.archive_size)
            .finish_non_exhaustive()
    }
}

impl EpubIndex {
    /// Build a lazy EPUB index from shared memory bytes, copying the compressed
    /// archive once so the index owns its backing independently of the caller.
    pub fn open_memory(data: &[u8], passphrase: Option<&str>) -> Result<Self> {
        if data.is_empty() || data.len() as u64 > Limits::MAX_INPUT {
            return Err(if data.len() as u64 > Limits::MAX_INPUT {
                Error::limit("EPUB exceeds 128 MiB limit")
            } else {
                Error::argument("Invalid EPUB bytes")
            });
        }
        let backing = ArchiveBacking::Memory(Arc::new(data.to_vec()));
        Self::from_zip(backing, data.len() as u64, passphrase)
    }

    /// Build a lazy EPUB index over an immutable seekable source without
    /// reading the whole archive. The source is retained until the index and
    /// all publications/documents derived from it are dropped.
    pub fn open_source(source: Arc<dyn ByteSource>, passphrase: Option<&str>) -> Result<Self> {
        let size = source.size();
        if size == 0 || size > Limits::MAX_INPUT {
            return Err(if size > Limits::MAX_INPUT {
                Error::limit("EPUB source exceeds 128 MiB limit")
            } else {
                Error::argument("Invalid EPUB source")
            });
        }
        let backing = ArchiveBacking::Source(source);
        Self::from_zip(backing, size, passphrase)
    }

    fn from_zip(
        backing: ArchiveBacking,
        archive_size: u64,
        passphrase: Option<&str>,
    ) -> Result<Self> {
        let mut zip = backing.open_zip()?;
        let lcp = open_lcp(&mut zip, passphrase)?;
        let mut doc = Document::new_empty(Format::Epub);
        let mut expanded = 0usize;
        let pending =
            parse_epub_metadata(&mut doc, &mut zip, false, &mut expanded, lcp.as_deref())?;
        doc.push_node(
            None,
            None,
            exreader_core::document::NodeKind::Document,
            None,
            None,
        )?;
        for ch in &pending.chapters {
            let res_id = doc.resources[ch.resource].id.clone();
            let res_path = doc.resources[ch.resource].path.clone();
            let chapter_index = doc.chapters.len();
            let root = doc.push_node(
                Some(0),
                Some(chapter_index),
                exreader_core::document::NodeKind::Chapter,
                None,
                None,
            )?;
            doc.chapters.push(Chapter {
                id: res_id,
                path: res_path,
                root,
                resource: Some(ch.resource),
                in_spine: ch.in_spine,
                linear: ch.linear,
            });
        }
        if let Some(pkg_bytes) = pending.package_xml
            && let Ok(pkg_doc) = parse_xml_memory_tree(&pkg_bytes, "package")
        {
            doc.package_doc = Some(Box::new(pkg_doc));
        }
        let mut index = Self {
            doc,
            backing,
            directory: zip,
            lcp,
            archive_size,
        };
        index.doc.set_resource_loader(index.resource_loader());
        index.doc.set_part_loader(index.part_loader());
        Ok(index)
    }

    /// Borrow the parsed package directory document (resources, chapters metadata,
    /// renditions, and optional raw OPF DOM).
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Logical archive byte size.
    pub fn archive_size(&self) -> u64 {
        self.archive_size
    }

    /// Shared lazy resource loader over the retained compressed archive.
    pub fn resource_loader(&self) -> Arc<dyn ResourceLoader> {
        Arc::new(ZipResourceLoader::indexed(
            self.backing.clone(),
            self.directory.clone(),
            self.lcp.clone(),
        ))
    }

    fn part_loader(&self) -> Arc<dyn PartLoader> {
        let parts = self
            .doc
            .chapters
            .iter()
            .map(|ch| {
                ch.resource
                    .and_then(|ri| self.doc.resources.get(ri))
                    .map(|res| (res.id.clone(), res.path.clone()))
            })
            .collect();
        Arc::new(EpubPartLoader {
            directory: self.directory.clone(),
            lcp: self.lcp.clone(),
            parts,
        })
    }

    /// Number of publication chapters in the spine/auxiliary directory.
    pub fn part_count(&self) -> usize {
        self.doc.chapters.len()
    }

    /// Load and parse one chapter into an independent snapshot document.
    pub fn load_part(&self, part: usize, control: Option<&Control<'_>>) -> Result<Document> {
        check_cancelled(control)?;
        let target = self
            .doc
            .chapters
            .get(part)
            .ok_or_else(|| Error::argument("Part is outside the publication"))?;
        let resource = target
            .resource
            .ok_or_else(|| Error::format("EPUB chapter has no backing resource"))?;
        let path = self
            .doc
            .resources
            .get(resource)
            .ok_or_else(|| Error::format("EPUB chapter resource is missing"))?
            .path
            .clone();
        let mut zip = self.directory.clone();
        let mut expanded = 0usize;
        let ch_bytes = read_epub_member(
            &mut zip,
            &path,
            MAX_RESOURCE_BYTES,
            &mut expanded,
            Limits::MAX_INPUT as usize,
            self.lcp.as_deref(),
        )?;
        check_cancelled(control)?;
        let mut doc = self.part_skeleton(part);
        parse_xml_chapter(&mut doc, &ch_bytes, resource, true, true, "html", None)?;
        drop(ch_bytes);
        add_unlisted_images(&mut doc, &mut zip, self.lcp.as_deref(), control)?;
        scan_media(&mut doc)?;
        doc.finish_projection()?;
        if doc.nodes.len() >= 1024 {
            doc.nodes.compact();
        }
        check_cancelled(control)?;
        Ok(doc)
    }

    /// Part-local manifest and lazy resource access, without loading the XHTML.
    pub fn part_metadata(&self, part: usize) -> Result<Document> {
        let mut chapter = self
            .doc
            .chapters
            .get(part)
            .ok_or_else(|| Error::argument("Part outside publication"))?
            .clone();
        let mut doc = self.part_skeleton(part);
        chapter.root = 1;
        chapter.in_spine = true;
        chapter.linear = true;
        doc.chapters.push(chapter);
        Ok(doc)
    }

    /// Open an unencrypted streaming member without materializing an LCP
    /// plaintext buffer outside the reader's workspace ledger.
    pub fn bounded_source(
        &self,
        part: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Box<dyn ChapterSource>> {
        let chapter = self
            .doc
            .chapters
            .get(part)
            .ok_or_else(|| Error::argument("Part outside publication"))?;
        if self
            .lcp
            .as_ref()
            .is_some_and(|lcp| lcp.has_resource(&chapter.path))
        {
            return Err(Error::unsupported(
                "Encrypted chapters require explicit snapshot loading",
            ));
        }
        self.chapter_source(part, MAX_RESOURCE_BYTES, control)
    }

    /// Retain the original OPF route when a part has been loaded independently.
    pub fn cfi_prefix(&self, part: usize, control: Option<&Control<'_>>) -> Result<String> {
        let chapter = self
            .doc
            .chapters
            .get(part)
            .filter(|c| c.in_spine)
            .ok_or_else(|| Error::argument("Not an EPUB spine part"))?;
        let package = self
            .doc
            .package_doc
            .as_deref()
            .ok_or_else(|| Error::format("EPUB has no OPF tree"))?;
        let (node, element) = package
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                n.name.as_deref().map(exreader_core::document::local_name) == Some("itemref")
                    && n.parent
                        .and_then(|p| package.nodes[p].name.as_deref())
                        .map(exreader_core::document::local_name)
                        == Some("spine")
            })
            .nth(part)
            .ok_or_else(|| Error::format("Missing EPUB spine route"))?;
        if element.attribute("idref") != Some(chapter.id.as_str()) {
            return Err(Error::format("Invalid spine route"));
        }
        let path = package.cfi_path_create(
            0,
            CfiPoint {
                node,
                offset: None,
                side: 0,
            },
            control,
        )?;
        Ok(format!("epubcfi({path}!"))
    }

    fn part_skeleton(&self, part: usize) -> Document {
        let mut doc = Document::new_empty(Format::Epub);
        doc.title.clone_from(&self.doc.title);
        doc.language.clone_from(&self.doc.language);
        doc.page_progression = self.doc.page_progression;
        doc.spread_none = self.doc.spread_none;
        doc.has_ncx = self.doc.has_ncx;
        doc.ncx_resource = self.doc.ncx_resource;
        doc.resources = self
            .doc
            .resources
            .iter()
            .map(|r| Resource {
                id: r.id.clone(),
                path: r.path.clone(),
                media_type: r.media_type.clone(),
                properties: r.properties.clone(),
                data: None,
            })
            .collect();
        if let Some(rend) = self.doc.renditions.get(part) {
            doc.renditions.push(*rend);
        }
        doc.set_resource_loader(self.resource_loader());
        doc
    }

    /// Stream one chapter's decompressed bytes into `sink` in bounded chunks.
    ///
    /// The sink receives nonempty chunks only; ZIP CRC validation completes
    /// before this method returns `Ok(())`. LCP-encrypted members are decoded
    /// in memory first (bounded to 32 MiB) and then streamed in 32 KiB chunks.
    pub fn stream_part<F>(
        &self,
        part: usize,
        member_limit: usize,
        control: Option<&Control<'_>>,
        mut sink: F,
    ) -> Result<()>
    where
        F: FnMut(&[u8]) -> Result<()>,
    {
        check_cancelled(control)?;
        let target = self
            .doc
            .chapters
            .get(part)
            .ok_or_else(|| Error::argument("Part is outside the publication"))?;
        let resource = target
            .resource
            .ok_or_else(|| Error::format("EPUB chapter has no backing resource"))?;
        let member_limit = member_limit.min(MAX_RESOURCE_BYTES);
        let path = self.doc.resources[resource].path.clone();
        let total_limit = Limits::MAX_INPUT as usize;
        if let Some(lcp) = &self.lcp
            && lcp.has_resource(&path)
        {
            let mut zip = self.directory.clone();
            let mut expanded = 0usize;
            let bytes = read_epub_member(
                &mut zip,
                &path,
                member_limit,
                &mut expanded,
                total_limit,
                Some(lcp.as_ref()),
            )?;
            for chunk in bytes.chunks(32 * 1024) {
                check_cancelled(control)?;
                sink(chunk)?;
            }
            return Ok(());
        }
        let mut zip = self.directory.clone();
        let mut expanded = 0usize;
        stream_zip_member_reader(
            &mut zip,
            &path,
            member_limit,
            total_limit,
            &mut expanded,
            control,
            &mut sink,
        )
    }

    /// Open a bounded streaming source over one chapter's decompressed bytes.
    ///
    /// Unencrypted members stream directly through a deflate reader with CRC
    /// validation at EOF; LCP-encrypted members are decrypted in memory
    /// (bounded to 32 MiB) and then exposed as a chunked source.
    pub fn chapter_source(
        &self,
        part: usize,
        member_limit: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Box<dyn ChapterSource>> {
        check_cancelled(control)?;
        let target = self
            .doc
            .chapters
            .get(part)
            .ok_or_else(|| Error::argument("Part is outside the publication"))?;
        let resource = target
            .resource
            .ok_or_else(|| Error::format("EPUB chapter has no backing resource"))?;
        let member_limit = member_limit.min(MAX_RESOURCE_BYTES);
        let path = self.doc.resources[resource].path.clone();
        if let Some(lcp) = &self.lcp
            && lcp.has_resource(&path)
        {
            let mut zip = self.directory.clone();
            let mut expanded = 0usize;
            let bytes = read_epub_member(
                &mut zip,
                &path,
                member_limit,
                &mut expanded,
                Limits::MAX_INPUT as usize,
                Some(lcp.as_ref()),
            )?;
            return Ok(Box::new(SliceChapterSource::new(bytes, 32 * 1024)));
        }
        let reader = self
            .backing
            .open_member(self.directory.clone(), &path, member_limit)?;
        Ok(Box::new(ZipChapterSource(reader)))
    }

    /// Parse the checked media overlay for one publication part.
    pub fn media_overlay(
        &self,
        part: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<exreader_core::document::MediaOverlay>> {
        let package = self
            .doc
            .package_doc
            .as_deref()
            .ok_or_else(|| Error::format("EPUB package document is unavailable"))?;
        parse_media_overlay_for_part(
            &self.doc,
            package,
            part,
            |index, ctl| self.load_part(index, ctl),
            control,
        )
    }

    /// Parse authored navigation from the package resources with cancellation.
    pub fn navigation(
        &self,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<exreader_core::document::DocNavigation>> {
        parse_epub_navigation_with_control(&self.doc, control)
    }

    /// Effective table of contents (`exr_publication_toc`).
    ///
    /// Authored entries win. Without a linked, non-license entry the reading
    /// order is scanned for chapter-title lines and, only when the whole book
    /// has none, for headings. Parts are loaded one at a time.
    pub fn toc(&self, control: Option<&Control<'_>>) -> Result<Vec<TocEntry>> {
        let navigation = parse_epub_navigation_with_control(&self.doc, control)?;
        self.doc
            .toc_with_navigation_controlled(&navigation, control)
    }
}

/// Parse an EPUB 2 or EPUB 3 archive into a complete structured [`Document`].
pub fn parse_epub(data: &[u8]) -> Result<Document> {
    parse_epub_with_passphrase(data, None)
}

/// Parse an EPUB 2 or EPUB 3 archive with an optional LCP Basic Profile 1.0 passphrase.
pub fn parse_epub_with_passphrase(data: &[u8], passphrase: Option<&str>) -> Result<Document> {
    if data.is_empty() || data.len() as u64 > Limits::MAX_INPUT {
        return Err(if data.len() as u64 > Limits::MAX_INPUT {
            Error::limit("EPUB exceeds 128 MiB limit")
        } else {
            Error::argument("Invalid EPUB bytes")
        });
    }
    let zip = open_zip(data)?;
    let shared = Arc::new(data.to_vec());
    parse_epub_inner(zip, Some(shared), None, passphrase, false)
}

/// Parse an EPUB 2 or EPUB 3 archive from a seekable [`ByteSource`].
pub fn parse_epub_source(source: Arc<dyn ByteSource>) -> Result<Document> {
    parse_epub_source_with_passphrase(source, None)
}

/// Parse an EPUB 2 or EPUB 3 archive from a seekable [`ByteSource`] with an
/// optional LCP Basic Profile 1.0 passphrase.
pub fn parse_epub_source_with_passphrase(
    source: Arc<dyn ByteSource>,
    passphrase: Option<&str>,
) -> Result<Document> {
    let size = source.size();
    if size == 0 || size > Limits::MAX_INPUT {
        return Err(if size > Limits::MAX_INPUT {
            Error::limit("EPUB exceeds 128 MiB limit")
        } else {
            Error::argument("Invalid EPUB source")
        });
    }
    let zip = open_zip_reader(ByteSourceReader::new(Arc::clone(&source)))?;
    parse_epub_inner(zip, None, Some(source), passphrase, false)
}

/// Parse an EPUB 2 or EPUB 3 archive in linear text-preview mode (`Format::EpubText`).
pub fn parse_epub_text_preview(data: &[u8]) -> Result<Document> {
    if data.is_empty() || data.len() as u64 > Limits::MAX_INPUT {
        return Err(if data.len() as u64 > Limits::MAX_INPUT {
            Error::limit("EPUB exceeds 128 MiB limit")
        } else {
            Error::argument("Invalid EPUB bytes")
        });
    }
    let zip = open_zip(data)?;
    let shared = Arc::new(data.to_vec());
    parse_epub_inner(zip, Some(shared), None, None, true)
}

fn parse_epub_inner<R: Read + Seek>(
    mut zip: zip::ZipArchive<R>,
    archive_bytes: Option<Arc<Vec<u8>>>,
    source: Option<Arc<dyn ByteSource>>,
    passphrase: Option<&str>,
    preview: bool,
) -> Result<Document> {
    let mut expanded = 0usize;
    let total_limit = Limits::MAX_INPUT as usize;

    let lcp = open_lcp(&mut zip, passphrase)?;
    let mut doc = Document::new_empty(if preview {
        Format::EpubText
    } else {
        Format::Epub
    });
    let pending_chapters =
        parse_epub_metadata(&mut doc, &mut zip, false, &mut expanded, lcp.as_deref())?;
    if let Some(shared) = archive_bytes {
        doc.set_archive_bytes(Arc::clone(&shared));
        doc.set_resource_loader(Arc::new(ZipResourceLoader::new_with_lcp(
            shared,
            lcp.clone(),
        )));
    } else if let Some(src) = source {
        doc.set_resource_loader(Arc::new(ZipResourceLoader::from_source(src, lcp.clone())));
    }

    // Keep raw OPF package DOM for full spine CFIs and media-overlay lookup.
    if let Some(pkg_bytes) = pending_chapters.package_xml
        && let Ok(pkg_doc) = parse_xml_memory_tree(&pkg_bytes, "package")
    {
        doc.package_doc = Some(Box::new(pkg_doc));
    }

    for ch in pending_chapters.chapters {
        let path = &doc.resources[ch.resource].path;
        let ch_bytes = read_epub_member(
            &mut zip,
            path,
            MAX_RESOURCE_BYTES,
            &mut expanded,
            total_limit,
            lcp.as_deref(),
        )?;
        parse_xml_chapter(
            &mut doc,
            &ch_bytes,
            ch.resource,
            ch.in_spine,
            ch.linear,
            "html",
            None,
        )?;
    }

    if !preview {
        add_unlisted_images(&mut doc, &mut zip, lcp.as_deref(), None)?;
        scan_media(&mut doc)?;
    }
    doc.finish_projection()?;
    if !preview {
        match parse_epub_navigation_with_control(&doc, None) {
            Ok(nav) => doc.navigation = nav,
            Err(err) => doc.navigation_error = Some(err.message),
        }
        if let Some(pkg) = doc.package_doc.as_deref() {
            match parse_media_overlays(&doc, pkg) {
                Ok(overlays) => doc.media_overlays = overlays,
                Err(err) => doc.media_overlay_error = Some(err.message),
            }
        }
    }
    if doc.chapters.is_empty() && doc.blocks().is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    Ok(doc)
}

/// Some EPUBs contain local pictures that the OPF omits. Recover only images
/// referenced by this snapshot, leaving the package index and validation alone.
fn add_unlisted_images<R: Read + Seek>(
    doc: &mut Document,
    zip: &mut zip::ZipArchive<R>,
    lcp: Option<&LcpContext>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let mut images = doc
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Image)
        .peekable();
    if images.peek().is_none() || doc.resources.len() >= MAX_RESOURCES {
        return Ok(());
    }

    // One lookup per member, even for repeated references to an unusable image.
    let mut seen: BTreeSet<_> = doc
        .resources
        .iter()
        .filter_map(|resource| zip.index_for_name(&resource.path))
        .collect();
    let xlink_href = format!("{XLINK_NS}href");
    for node in images {
        if doc.resources.len() >= MAX_RESOURCES {
            break;
        }
        let src = match node.html_tag(doc.format) {
            "img" => node.attribute("src"),
            "image" => node
                .attribute(&xlink_href)
                .or_else(|| node.attribute("href")),
            _ => None,
        };
        let Some(src) = src else { continue };
        let Some(chapter) = node.chapter.and_then(|i| doc.chapters.get(i)) else {
            continue;
        };
        let Some(path) = resolve_path(&chapter.path, src) else {
            continue;
        };
        let Some(index) = zip.index_for_name(&path) else {
            continue;
        };
        if !seen.insert(index) || lcp.is_some_and(|ctx| ctx.has_resource(&path)) {
            continue;
        }
        let Some(media_type) = raster_media_type(&path) else {
            continue;
        };
        check_cancelled(control)?;
        // Inspect ZIP metadata only. ResourceLoader enforces the same limit on
        // actual decompressed bytes when the renderer requests the image.
        let Ok(entry) = zip.by_index_raw(index) else {
            continue;
        };
        if entry.encrypted()
            || entry.is_dir()
            || entry.size() == 0
            || entry.size() > MAX_RESOURCE_BYTES as u64
        {
            continue;
        }
        doc.resources.push(Resource {
            id: String::new(),
            path,
            media_type: media_type.to_owned(),
            properties: String::new(),
            data: None,
        });
    }
    Ok(())
}

fn raster_media_type(path: &str) -> Option<&'static str> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        "webp" => Some("image/webp"),
        "avif" => Some("image/avif"),
        "tif" | "tiff" => Some("image/tiff"),
        _ => None,
    }
}

fn read_epub_member<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    path: &str,
    member_limit: usize,
    expanded: &mut usize,
    total_limit: usize,
    lcp: Option<&LcpContext>,
) -> Result<Vec<u8>> {
    let is_enc = lcp.is_some_and(|c| c.has_resource(path));
    let read_limit = if is_enc {
        member_limit
            .saturating_add(32)
            .min(Limits::MAX_INPUT as usize)
    } else {
        member_limit
    };
    let mut bytes = read_zip_member_reader(zip, path, read_limit, expanded, total_limit)?;
    if let Some(ctx) = lcp {
        ctx.decode_resource(path, &mut bytes)?;
    }
    if bytes.len() > member_limit {
        return Err(Error::limit(format!(
            "ZIP member exceeds extraction limit: {path}"
        )));
    }
    Ok(bytes)
}

/// Strict OCF/EPUB structure checker mirroring `exr_epub_validate_memory`.
pub fn validate_epub_memory(data: &[u8]) -> Result<()> {
    if data.is_empty() || data.len() as u64 > Limits::MAX_INPUT {
        return Err(if data.len() as u64 > Limits::MAX_INPUT {
            Error::limit("EPUB exceeds 128 MiB limit")
        } else {
            Error::argument("Invalid EPUB bytes")
        });
    }
    let mut zip = open_zip(data).map_err(|e| {
        Error::format(format!(
            "Strict EPUB: (archive): expected valid ZIP container, found {e}"
        ))
    })?;
    validate_strict_mimetype(data, &mut zip)?;
    validate_strict_members(data, &mut zip)?;
    if !has_zip_member(&zip, "META-INF/container.xml") {
        return Err(Error::format(
            "Strict EPUB: member 'META-INF/container.xml': expected container descriptor, found no such member",
        ));
    }
    let mut doc = Document::new_empty(Format::Epub);
    let mut expanded = 0usize;
    let _ = parse_epub_metadata(&mut doc, &mut zip, true, &mut expanded, None)?;
    for res in &doc.resources {
        if !has_zip_member(&zip, &res.path) {
            return Err(Error::format(format!(
                "Strict EPUB: member '{}': expected manifest item '{}' to exist in the ZIP, found no member with that exact (case-sensitive) path",
                res.path, res.id
            )));
        }
    }
    Ok(())
}

/// Validate an EPUB file on disk using [`validate_epub_memory`].
pub fn validate_epub(path: impl AsRef<std::path::Path>) -> Result<()> {
    let bytes = exreader_core::source::read_file_limited(path, Limits::MAX_INPUT)?;
    validate_epub_memory(&bytes)
}

fn validate_strict_mimetype(raw: &[u8], zip: &mut zip::ZipArchive<Cursor<&[u8]>>) -> Result<()> {
    const WANT: &[u8] = b"application/epub+zip";
    let Some(index) = zip.index_for_name("mimetype") else {
        return Err(Error::format(
            "Strict EPUB: member 'mimetype': expected a member named exactly 'mimetype', found no such member",
        ));
    };
    let mut expanded = 0usize;
    let entry = zip.by_index_raw(index).map_err(|e| {
        Error::format(format!(
            "Strict EPUB: member 'mimetype': expected valid local header at offset 0, found {e}"
        ))
    })?;
    if entry.header_start() != 0 {
        return Err(Error::format(format!(
            "Strict EPUB: member 'mimetype': expected to be the first ZIP member (offset 0), found offset {}",
            entry.header_start()
        )));
    }
    if entry.compression() != zip::CompressionMethod::Stored {
        return Err(Error::format(format!(
            "Strict EPUB: member 'mimetype': expected stored without compression (method 0), found {:?}",
            entry.compression()
        )));
    }
    if let Some(extra) = entry.extra_data()
        && !extra.is_empty()
    {
        return Err(Error::format(format!(
            "Strict EPUB: member 'mimetype': expected no local-header extra field, found {} bytes",
            extra.len()
        )));
    }
    let extra_len = if raw.len() >= 30 && &raw[0..4] == b"PK\x03\x04" {
        u16::from_le_bytes([raw[28], raw[29]])
    } else {
        0
    };
    if extra_len != 0 {
        return Err(Error::format(format!(
            "Strict EPUB: member 'mimetype': expected no local-header extra field, found {extra_len} bytes of local-header extra data"
        )));
    }
    let comp_size = entry.compressed_size();
    let size = entry.size();
    drop(entry);
    if comp_size != WANT.len() as u64 {
        return Err(Error::format(format!(
            "Strict EPUB: member 'mimetype': expected compressed size 20 bytes, found {comp_size} bytes"
        )));
    }
    if size != WANT.len() as u64 {
        return Err(Error::format(format!(
            "Strict EPUB: member 'mimetype': expected 20 bytes 'application/epub+zip', found {size} bytes"
        )));
    }
    let body = read_zip_member(zip, "mimetype", WANT.len(), &mut expanded, WANT.len()).map_err(
        |e| {
            Error::format(format!(
                "Strict EPUB: member 'mimetype': expected 20 stored bytes 'application/epub+zip', found {e}"
            ))
        },
    )?;
    if body != WANT {
        return Err(Error::format(
            "Strict EPUB: member 'mimetype': expected content 'application/epub+zip', found mismatched bytes",
        ));
    }
    Ok(())
}

fn validate_strict_members(raw: &[u8], zip: &mut zip::ZipArchive<Cursor<&[u8]>>) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut total_uncomp = 0u64;
    for i in 0..zip.len() {
        let fallback_name = zip.name_for_index(i).unwrap_or("(archive)").to_owned();
        let entry = zip.by_index_raw(i).map_err(|e| {
            Error::format(format!(
                "Strict EPUB: member '{fallback_name}': expected valid local header, found {e}"
            ))
        })?;
        let name = entry.name().to_owned();
        if !seen.insert(name.clone()) {
            return Err(Error::format(format!(
                "Strict EPUB: member '{name}': expected a unique member name, found duplicate"
            )));
        }
        if entry.encrypted() {
            return Err(Error::format(format!(
                "Strict EPUB: member '{name}': expected unencrypted member, found encrypted"
            )));
        }
        let local_ofs = entry.header_start() as usize;
        if local_ofs + 30 > raw.len() || &raw[local_ofs..local_ofs + 4] != b"PK\x03\x04" {
            return Err(Error::format(format!(
                "Strict EPUB: member '{name}': expected local header at offset {local_ofs}, found missing or invalid header"
            )));
        }
        let flags = u16::from_le_bytes([raw[local_ofs + 6], raw[local_ofs + 7]]);
        let method = u16::from_le_bytes([raw[local_ofs + 8], raw[local_ofs + 9]]);
        let local_crc = u32::from_le_bytes([
            raw[local_ofs + 14],
            raw[local_ofs + 15],
            raw[local_ofs + 16],
            raw[local_ofs + 17],
        ]);
        let local_comp = u32::from_le_bytes([
            raw[local_ofs + 18],
            raw[local_ofs + 19],
            raw[local_ofs + 20],
            raw[local_ofs + 21],
        ]);
        let local_uncomp = u32::from_le_bytes([
            raw[local_ofs + 22],
            raw[local_ofs + 23],
            raw[local_ofs + 24],
            raw[local_ofs + 25],
        ]);
        let name_len = u16::from_le_bytes([raw[local_ofs + 26], raw[local_ofs + 27]]) as usize;
        if local_ofs + 30 + name_len > raw.len()
            || &raw[local_ofs + 30..local_ofs + 30 + name_len] != name.as_bytes()
        {
            return Err(Error::format(format!(
                "Strict EPUB: member '{name}': expected local filename '{name}', found mismatched local header name"
            )));
        }
        let expected_method = match entry.compression() {
            zip::CompressionMethod::Stored => 0u16,
            zip::CompressionMethod::Deflated => 8u16,
            _ => {
                return Err(Error::format(format!(
                    "Strict EPUB: member '{name}': expected Stored (0) or Deflated (8) compression, found unsupported method {method}"
                )));
            }
        };
        if method != expected_method {
            return Err(Error::format(format!(
                "Strict EPUB: member '{name}': expected compression method {expected_method}, found {method}"
            )));
        }
        if (flags & 8) == 0 && local_comp != u32::MAX && local_uncomp != u32::MAX {
            if local_crc != entry.crc32() {
                return Err(Error::format(format!(
                    "Strict EPUB: member '{name}': expected local CRC-32 {:#010x}, found {:#010x}",
                    entry.crc32(),
                    local_crc
                )));
            }
            if u64::from(local_comp) != entry.compressed_size()
                || u64::from(local_uncomp) != entry.size()
            {
                return Err(Error::format(format!(
                    "Strict EPUB: member '{name}': expected local sizes ({}/{}) from central directory, found ({}/{})",
                    entry.compressed_size(),
                    entry.size(),
                    local_comp,
                    local_uncomp
                )));
            }
        }
        let sz = entry.size();
        let crc = entry.crc32();
        if sz == 0 && crc != 0 {
            return Err(Error::format(format!(
                "Strict EPUB: member '{name}': expected CRC-32 0 for empty member, found {crc}"
            )));
        }
        total_uncomp = total_uncomp.saturating_add(sz);
        if sz > Limits::MAX_INPUT || total_uncomp > Limits::MAX_INPUT {
            return Err(Error::format(format!(
                "Strict EPUB: member '{name}': expected uncompressed size <= {} bytes, found {sz} bytes",
                Limits::MAX_INPUT
            )));
        }
        drop(entry);
        // Decompress fully (bounded) to verify CRC-32 integrity.
        let mut dummy = 0usize;
        let _ = read_zip_member(
            zip,
            &name,
            Limits::MAX_INPUT as usize,
            &mut dummy,
            Limits::MAX_INPUT as usize,
        )
        .map_err(|e| {
            Error::format(format!(
                "Strict EPUB: member '{name}': expected valid stream and CRC-32, found {e}"
            ))
        })?;
    }
    Ok(())
}

struct PendingChapter {
    resource: usize,
    in_spine: bool,
    linear: bool,
}

struct PendingEpub {
    chapters: Vec<PendingChapter>,
    package_xml: Option<Vec<u8>>,
}

struct ManifestItem {
    id: String,
    href: String,
    media_type: String,
    properties: String,
}

/// Only these path-addressed resources can have multiple manifest IDs.
pub(crate) fn is_manifest_alias_type(media_type: &str) -> bool {
    media_type == "text/css" || media_type.starts_with("image/")
}

struct SpineRef {
    idref: String,
    linear: bool,
    layout: u8,
    side: SpreadSide,
}

fn parse_epub_metadata<R: Read + Seek>(
    doc: &mut Document,
    zip: &mut zip::ZipArchive<R>,
    strict: bool,
    expanded: &mut usize,
    lcp: Option<&LcpContext>,
) -> Result<PendingEpub> {
    let total_limit = Limits::MAX_INPUT as usize;
    let container_bytes = read_epub_member(
        zip,
        "META-INF/container.xml",
        MAX_RESOURCE_BYTES,
        expanded,
        total_limit,
        lcp,
    )?;
    let container_str = decode_xml_bytes(&container_bytes)?;
    let container_xml = parse_xml(&container_str)?;
    let opf_raw = container_xml
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "rootfile")
        .and_then(|n| n.attribute("full-path"))
        .ok_or_else(|| Error::format("Invalid EPUB container"))?;
    let opf_path =
        resolve_path("", opf_raw).ok_or_else(|| Error::format("Unsafe EPUB root path"))?;
    let opf_bytes = read_epub_member(
        zip,
        &opf_path,
        MAX_RESOURCE_BYTES,
        expanded,
        total_limit,
        lcp,
    )?;
    let opf_str = decode_xml_bytes(&opf_bytes)?;
    let opf_xml = parse_xml(&opf_str)?;

    let mut manifest = Vec::<ManifestItem>::new();
    let mut spine = Vec::<SpineRef>::new();
    let mut toc_id: Option<String> = None;
    let mut cover_meta_id: Option<String> = None;
    let mut pkg_layout = 0u8;
    let mut spread_none = false;
    let mut vp_w = 0.0f32;
    let mut vp_h = 0.0f32;
    let mut page_progression = Direction::Auto;

    parse_opf_tree(
        &opf_xml,
        doc,
        &mut manifest,
        &mut spine,
        &mut toc_id,
        &mut cover_meta_id,
        &mut pkg_layout,
        &mut spread_none,
        &mut vp_w,
        &mut vp_h,
        &mut page_progression,
    )?;
    if spine.is_empty() {
        return Err(Error::format("EPUB has no readable spine"));
    }
    doc.page_progression = page_progression;
    doc.spread_none = spread_none;

    let mut res_ids = BTreeSet::new();
    let mut res_paths = BTreeMap::new();
    for item in &manifest {
        if item.id.is_empty() {
            return Err(Error::format("Invalid EPUB manifest resource"));
        }
        let resolved = resolve_path(&opf_path, &item.href).or_else(|| {
            if strict {
                return None;
            }
            let alt = resolve_path_zip_nl(&opf_path, &item.href)?;
            has_zip_member(zip, &alt).then_some(alt)
        });
        let Some(path) = resolved else {
            return Err(Error::format("Invalid EPUB manifest resource"));
        };
        let media_type = item.media_type.as_str();
        let previous = res_paths.insert(path.clone(), media_type);
        if !res_ids.insert(item.id.as_str())
            || previous.is_some_and(|first| {
                strict || first != media_type || !is_manifest_alias_type(media_type)
            })
        {
            return Err(Error::format("Duplicate EPUB manifest resource"));
        }
        let mut properties = item.properties.clone();
        // Propagate EPUB 2 `<meta name="cover" content="id">` to `cover-image`.
        if cover_meta_id.as_deref() == Some(item.id.as_str())
            && !has_token(Some(&properties), "cover-image")
        {
            if !properties.is_empty() {
                properties.push(' ');
            }
            properties.push_str("cover-image");
        }
        doc.resources.push(Resource {
            id: item.id.clone(),
            path,
            media_type: item.media_type.clone(),
            properties,
            data: None,
        });
    }

    if let Some(tid) = toc_id {
        doc.has_ncx = true;
        doc.ncx_resource = doc.resources.iter().position(|r| r.id == tid);
    }

    let mut pending = Vec::new();
    let mut in_spine_res = BTreeSet::new();
    for sref in &spine {
        let Some(res_idx) = doc.resources.iter().position(|r| r.id == sref.idref) else {
            return Err(Error::format("EPUB spine must reference XHTML"));
        };
        let mt = &doc.resources[res_idx].media_type;
        if !mt.is_empty() && mt != "application/xhtml+xml" {
            return Err(Error::format("EPUB spine must reference XHTML"));
        }
        if pending.len() >= MAX_CHAPTERS {
            return Err(Error::limit("Chapter limit exceeded"));
        }
        in_spine_res.insert(res_idx);
        pending.push(PendingChapter {
            resource: res_idx,
            in_spine: true,
            linear: sref.linear,
        });
    }
    // Auxiliary non-spine XHTML items (EPUB 3 nav, out-of-spine notes).
    for (res_idx, res) in doc.resources.iter().enumerate() {
        if res.media_type == "application/xhtml+xml" && !in_spine_res.contains(&res_idx) {
            if pending.len() >= MAX_CHAPTERS {
                return Err(Error::limit("Chapter limit exceeded"));
            }
            pending.push(PendingChapter {
                resource: res_idx,
                in_spine: false,
                linear: false,
            });
        }
    }

    let any_override = spine
        .iter()
        .any(|s| s.layout != 0 || s.side != SpreadSide::Auto);
    if pkg_layout != 0 || any_override || vp_w > 0.0 {
        doc.renditions = (0..pending.len())
            .map(|i| {
                let (item_layout, side) = spine
                    .get(i)
                    .map_or((0, SpreadSide::Auto), |s| (s.layout, s.side));
                let fixed = if i < spine.len() {
                    if item_layout != 0 {
                        item_layout == 1
                    } else {
                        pkg_layout == 1
                    }
                } else {
                    false
                };
                Rendition {
                    fixed,
                    spread: side,
                    viewport_width: vp_w,
                    viewport_height: vp_h,
                }
            })
            .collect();
    }
    let _ = Chapter {
        id: String::new(),
        path: String::new(),
        root: 0,
        resource: None,
        in_spine: false,
        linear: false,
    };
    Ok(PendingEpub {
        chapters: pending,
        package_xml: Some(opf_bytes),
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_opf_tree(
    xml: &XmlDoc<'_>,
    doc: &mut Document,
    manifest: &mut Vec<ManifestItem>,
    spine: &mut Vec<SpineRef>,
    toc_id: &mut Option<String>,
    cover_meta_id: &mut Option<String>,
    pkg_layout: &mut u8,
    spread_none: &mut bool,
    vp_w: &mut f32,
    vp_h: &mut f32,
    page_progression: &mut Direction,
) -> Result<()> {
    for node in xml.descendants() {
        if !node.is_element() {
            continue;
        }
        let tag = node.tag_name().name();
        let ns = node.tag_name().namespace();
        match tag {
            "item" => {
                let (Some(id), Some(href)) = (node.attribute("id"), node.attribute("href")) else {
                    return Err(Error::format("OPF manifest item missing id or href"));
                };
                if manifest.len() >= 10_000 {
                    return Err(Error::limit("EPUB manifest exceeds 10000 items"));
                }
                manifest.push(ManifestItem {
                    id: id.to_owned(),
                    href: href.to_owned(),
                    media_type: node.attribute("media-type").unwrap_or("").to_owned(),
                    properties: node.attribute("properties").unwrap_or("").to_owned(),
                });
            }
            "itemref" => {
                let Some(idref) = node.attribute("idref") else {
                    return Err(Error::format("OPF spine itemref missing idref"));
                };
                if spine.len() >= 10_000 {
                    return Err(Error::limit("EPUB spine exceeds 10000 items"));
                }
                let linear = node.attribute("linear") != Some("no");
                let props = node.attribute("properties");
                let layout = if has_token(props, "rendition:layout-pre-paginated") {
                    1
                } else if has_token(props, "rendition:layout-reflowable") {
                    2
                } else {
                    0
                };
                let side = if has_token(props, "page-spread-left")
                    || has_token(props, "rendition:page-spread-left")
                {
                    SpreadSide::Left
                } else if has_token(props, "page-spread-right")
                    || has_token(props, "rendition:page-spread-right")
                {
                    SpreadSide::Right
                } else if has_token(props, "page-spread-center")
                    || has_token(props, "rendition:page-spread-center")
                {
                    SpreadSide::Center
                } else {
                    SpreadSide::Auto
                };
                spine.push(SpineRef {
                    idref: idref.to_owned(),
                    linear,
                    layout,
                    side,
                });
            }
            "spine" => {
                if toc_id.is_none()
                    && let Some(t) = node.attribute("toc")
                {
                    *toc_id = Some(t.to_owned());
                }
                match node.attribute("page-progression-direction") {
                    Some("rtl") => *page_progression = Direction::Rtl,
                    Some("ltr") => *page_progression = Direction::Ltr,
                    _ => {}
                }
            }
            "meta" => {
                if node.attribute("name") == Some("cover")
                    && let Some(content) = node.attribute("content").filter(|s| !s.is_empty())
                {
                    *cover_meta_id = Some(content.to_owned());
                }
                if node.attribute("refines").is_none()
                    && let Some(prop) = node.attribute("property")
                {
                    let val = xml_child_text(node);
                    let trimmed = val.trim();
                    match prop {
                        "rendition:layout" => {
                            *pkg_layout = match trimmed {
                                "pre-paginated" => 1,
                                "reflowable" => 2,
                                _ => 0,
                            };
                        }
                        "rendition:viewport" => {
                            if let Some((w, h)) = parse_viewport(trimmed) {
                                *vp_w = w;
                                *vp_h = h;
                            }
                        }
                        "rendition:spread" => {
                            *spread_none = trimmed == "none";
                        }
                        _ => {}
                    }
                }
            }
            "title" => {
                let text = xml_child_text(node);
                if doc.title.is_empty() && !text.is_empty() {
                    doc.title.clone_from(&text);
                }
                if ns == Some(DC_NS) && !text.trim().is_empty() {
                    doc.metadata.push(MetadataEntry::new(
                        format!("{DCTERMS_PREFIX}title"),
                        text.trim(),
                    ));
                }
            }
            "language" if ns == Some(DC_NS) => {
                let text = xml_child_text(node);
                let trimmed = text.trim();
                if doc.language.is_none() && !trimmed.is_empty() {
                    doc.language = Some(trimmed.to_owned());
                }
                if !trimmed.is_empty() {
                    doc.metadata.push(MetadataEntry::new(
                        format!("{DCTERMS_PREFIX}language"),
                        trimmed,
                    ));
                }
            }
            "creator" | "subject" | "description" | "publisher" | "contributor" | "date"
            | "type" | "format" | "identifier" | "source" | "relation" | "coverage" | "rights"
                if ns == Some(DC_NS) =>
            {
                let text = xml_child_text(node);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    doc.metadata.push(MetadataEntry::new(
                        format!("{DCTERMS_PREFIX}{tag}"),
                        trimmed,
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}
