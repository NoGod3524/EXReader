// SPDX-License-Identifier: MIT

//! EPUB 2 & EPUB 3 package ingestion, chapter loading, cover detection,
//! rendition parsing, navigation, media overlays, and strict OCF validation
//! mirroring `src/formats.c`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Seek};
use std::sync::Arc;

use exreader_core::document::{
    Chapter, Document, MAX_CHAPTERS, MAX_RESOURCE_BYTES, Rendition, Resource, SpreadSide,
    parse_viewport,
};
use exreader_core::error::{Error, Format, Limits, Result};
use exreader_core::source::ByteSource;
use exreader_core::text::{Direction, MetadataEntry, has_token, resolve_path, resolve_path_zip_nl};
use roxmltree::Document as XmlDoc;

use crate::archive::{
    ByteSourceReader, ZipResourceLoader, has_zip_member, open_zip, open_zip_reader,
    read_zip_member, read_zip_member_reader,
};
use crate::lcp::{LcpContext, open_lcp};
use crate::media::scan_media;
use crate::media_overlay::parse_media_overlays;
use crate::navigation::parse_epub_navigation;
use crate::xml::{
    decode_xml_bytes, parse_xml, parse_xml_chapter, parse_xml_memory_tree, xml_child_text,
};

const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const DCTERMS_PREFIX: &str = "http://purl.org/dc/terms/";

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
        scan_media(&mut doc)?;
    }
    doc.finish_projection()?;
    if !preview {
        if let Ok(nav) = parse_epub_navigation(&doc) {
            doc.navigation = nav;
        }
        if let Some(pkg) = doc.package_doc.as_deref()
            && let Ok(overlays) = parse_media_overlays(&doc, pkg)
        {
            doc.media_overlays = overlays;
        }
    }
    if doc.chapters.is_empty() && doc.blocks().is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    Ok(doc)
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
    let mut zip = open_zip(data)?;
    validate_strict_mimetype(data, &mut zip)?;
    validate_strict_members(data, &mut zip)?;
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
    let entry = zip
        .by_index_raw(index)
        .map_err(|e| Error::format(format!("Strict EPUB: member 'mimetype': {e}")))?;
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
    let size = entry.size();
    drop(entry);
    if size != WANT.len() as u64 {
        return Err(Error::format(format!(
            "Strict EPUB: member 'mimetype': expected 20 bytes 'application/epub+zip', found {size} bytes"
        )));
    }
    let body = read_zip_member(zip, "mimetype", WANT.len(), &mut expanded, WANT.len())?;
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
        let entry = zip
            .by_index_raw(i)
            .map_err(|e| Error::format(format!("Strict EPUB: unreadable entry {i}: {e}")))?;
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
                "Strict EPUB: member '{name}': expected local header at offset {local_ofs}, missing"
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
                "Strict EPUB: member '{name}': local filename does not match central directory"
            )));
        }
        let expected_method = match entry.compression() {
            zip::CompressionMethod::Stored => 0u16,
            zip::CompressionMethod::Deflated => 8u16,
            _ => {
                return Err(Error::format(format!(
                    "Strict EPUB: member '{name}': unsupported ZIP compression method"
                )));
            }
        };
        if method != expected_method {
            return Err(Error::format(format!(
                "Strict EPUB: member '{name}': compression method mismatch ({method} vs {expected_method})"
            )));
        }
        if (flags & 8) == 0 && local_comp != u32::MAX && local_uncomp != u32::MAX {
            if local_crc != entry.crc32() {
                return Err(Error::format(format!(
                    "Strict EPUB: member '{name}': CRC-32 mismatch"
                )));
            }
            if u64::from(local_comp) != entry.compressed_size()
                || u64::from(local_uncomp) != entry.size()
            {
                return Err(Error::format(format!(
                    "Strict EPUB: member '{name}': size mismatch between central directory and local header"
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
                "Strict EPUB: member '{name}': uncompressed size exceeds 128 MiB limit"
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
        )?;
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
        if !res_ids.insert(item.id.clone()) || res_paths.contains_key(&path) {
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
        let idx = doc.resources.len();
        res_paths.insert(path.clone(), idx);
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
