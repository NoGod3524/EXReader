// SPDX-License-Identifier: MIT

//! Structure-preserving EPUB metadata and cover writer mirroring `src/epub_write.c`
//! (`exr_epub_metadata_write`).

use std::collections::{BTreeSet, VecDeque};
use std::io::{Cursor, Write};

use exreader_core::document::{Document, NodeKind};
use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::text::{canonical_path, has_token, is_valid_xml_text, resolve_path, uri_decode};
use roxmltree::{Document as XmlDoc, Node as XmlNode, ParsingOptions};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::archive::{
    MAX_ZIP_MEMBERS, has_zip_member, open_zip, read_zip_member, reject_duplicate_zip_entries,
};
use crate::xml::{decode_xml_bytes, parse_xml_memory_tree, reject_xml_entities};

const OPF_NS: &str = "http://www.idpf.org/2007/opf";
const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const DCT_NS: &str = "http://purl.org/dc/terms/";
const CONTAINER_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:container";
const XMLENC_NS: &str = "http://www.w3.org/2001/04/xmlenc#";
const XML_BASE_KEY: &str = "http://www.w3.org/XML/1998/namespace|base";

const MAX_PACKAGE_XML_BYTES: usize = 4 * 1024 * 1024;
const MAX_WRITTEN_PACKAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_COVER_BYTES: usize = 16 * 1024 * 1024;
const MAX_METADATA_VALUE_BYTES: usize = 65_536;
const MAX_METADATA_CHANGES: usize = 64;
const MAX_METADATA_PROPERTIES: usize = 4_096;

const ALLOWED_KEYS: [&str; 14] = [
    "title",
    "creator",
    "subject",
    "description",
    "publisher",
    "contributor",
    "date",
    "type",
    "format",
    "source",
    "language",
    "relation",
    "coverage",
    "rights",
];

/// Cover designation update passed to [`epub_metadata_write`] (`exr_epub_cover`).
///
/// Set `data` to `None` to clear the cover designation while retaining the old
/// resource bytes in the archive. Set `data` to `Some(bytes)` with matching
/// `media_type` (`"image/png"` or `"image/jpeg"`) to replace or add the cover.
#[derive(Debug, Clone, Copy)]
pub struct EpubCover<'a> {
    /// Raw PNG or JPEG bytes (`None` clears the cover designation).
    pub data: Option<&'a [u8]>,
    /// `"image/png"` or `"image/jpeg"` when `data` is `Some`.
    pub media_type: Option<&'a str>,
}

/// Patch Dublin Core metadata entries and/or cover designation inside an EPUB ZIP
/// while preserving all unmodified chapter and resource bytes (`exr_epub_metadata_write`).
///
/// Each `(key, value)` entry uses a `http://purl.org/dc/terms/<term>` URI key.
/// Passing `value: None` deletes optional properties; `Some("")` writes an empty
/// element. Required `title` and `language` cannot be empty, whitespace-only, or
/// deleted. Passing empty `changes` and `cover: None` returns an identical copy.
pub fn epub_metadata_write(
    data: &[u8],
    changes: &[(&str, Option<&str>)],
    cover: Option<&EpubCover<'_>>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    if data.is_empty() {
        return Err(Error::argument("Invalid EPUB metadata writing input"));
    }
    if data.len() as u64 > Limits::MAX_INPUT || changes.len() > MAX_METADATA_CHANGES {
        return Err(Error::limit("EPUB metadata writing input exceeds limits"));
    }

    for (i, &(key, value)) in changes.iter().enumerate() {
        let Some(local) = key.strip_prefix(DCT_NS) else {
            return Err(Error::argument("Unsupported EPUB metadata key"));
        };
        if !ALLOWED_KEYS.contains(&local) {
            return Err(Error::argument("Unsupported EPUB metadata key"));
        }
        if matches!(local, "title" | "language")
            && value.is_none_or(|v| v.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')))
        {
            return Err(Error::argument(
                "Required EPUB title/language cannot be empty or deleted",
            ));
        }
        if changes[..i].iter().any(|&(prev, _)| prev == key) {
            return Err(Error::argument("Duplicate EPUB metadata key"));
        }
        if let Some(val) = value {
            if val.len() > MAX_METADATA_VALUE_BYTES {
                return Err(Error::limit("EPUB metadata value exceeds 64 KiB"));
            }
            if val.contains('\0') || !is_valid_xml_text(val) {
                return Err(Error::encoding(
                    "EPUB metadata value contains characters forbidden in XML 1.0",
                ));
            }
        }
    }

    if let Some(cov) = cover {
        match cov.data {
            None => {}
            Some(bytes) => {
                if bytes.is_empty() {
                    return Err(Error::argument("Invalid EPUB cover input"));
                }
                if bytes.len() > MAX_COVER_BYTES {
                    return Err(Error::limit("EPUB cover exceeds 16 MiB"));
                }
                let ok_png =
                    cov.media_type == Some("image/png") && bytes.starts_with(b"\x89PNG\r\n\x1a\n");
                let ok_jpeg =
                    cov.media_type == Some("image/jpeg") && bytes.starts_with(&[0xff, 0xd8, 0xff]);
                if !ok_png && !ok_jpeg {
                    return Err(Error::format(
                        "EPUB cover requires PNG or JPEG with matching signature",
                    ));
                }
            }
        }
    }

    check_cancelled(control)?;
    if changes.is_empty() && cover.is_none() {
        return Ok(data.to_vec());
    }

    reject_duplicate_zip_entries(data)?;
    let mut input = open_zip(data)?;
    let files = input.len();
    if files == 0 || files > MAX_ZIP_MEMBERS {
        return Err(Error::limit("EPUB member count exceeds limits"));
    }

    let mut names = Vec::with_capacity(files);
    let mut seen_names = BTreeSet::new();
    for i in 0..files {
        let entry = input
            .by_index_raw(i)
            .map_err(|err| Error::format(format!("Invalid EPUB member: {err}")))?;
        if entry.encrypted() {
            return Err(Error::format("Invalid or encrypted EPUB member"));
        }
        let name = entry.name().to_owned();
        if name.is_empty() || name.len() >= 2048 || name.contains('\0') {
            return Err(Error::format("Invalid EPUB member path"));
        }
        let checked = if entry.is_dir() {
            name.strip_suffix('/').unwrap_or(&name)
        } else {
            &name
        };
        if !canonical_path(checked) {
            return Err(Error::format("Invalid EPUB member path"));
        }
        if matches!(
            name.as_str(),
            "META-INF/signatures.xml" | "META-INF/rights.xml"
        ) {
            return Err(Error::format(
                "Signed or rights-controlled EPUB is not writable",
            ));
        }
        if !seen_names.insert(name.clone()) {
            return Err(Error::format("Duplicate EPUB member path"));
        }
        names.push(name);
        check_cancelled(control)?;
    }

    let mut expanded = 0usize;
    let total_cap = Limits::MAX_INPUT as usize;
    let mime = read_zip_member(&mut input, "mimetype", 64, &mut expanded, total_cap)
        .map_err(|_| Error::format("Invalid EPUB mimetype"))?;
    if mime != b"application/epub+zip" {
        return Err(Error::format("Invalid EPUB mimetype"));
    }

    let container_bytes = read_zip_member(
        &mut input,
        "META-INF/container.xml",
        MAX_PACKAGE_XML_BYTES,
        &mut expanded,
        total_cap,
    )?;
    let container_doc = parse_xml_memory_tree(&container_bytes, "container")?;
    let mut package_path: Option<String> = None;
    let rootfile_name = format!("{CONTAINER_NS}|rootfile");
    for node in &container_doc.nodes {
        if node.name.as_deref() == Some(rootfile_name.as_str()) {
            let Some(full) = node.attribute("full-path") else {
                return Err(Error::format("EPUB requires one unambiguous package path"));
            };
            let Some(resolved) = resolve_path("", full) else {
                return Err(Error::format("EPUB requires one unambiguous package path"));
            };
            if package_path.is_some() {
                return Err(Error::format("EPUB requires one unambiguous package path"));
            }
            package_path = Some(resolved);
        }
    }
    let package_path = package_path.ok_or_else(|| Error::format("Missing EPUB rootfile"))?;

    let pkg_bytes = read_zip_member(
        &mut input,
        &package_path,
        MAX_PACKAGE_XML_BYTES,
        &mut expanded,
        total_cap,
    )?;
    let pkg_doc = parse_xml_memory_tree(&pkg_bytes, "package")?;
    let ch_root = pkg_doc
        .chapters
        .first()
        .ok_or_else(|| Error::format("Invalid EPUB package namespace"))?
        .root;
    let opf_pkg = format!("{OPF_NS}|package");
    let root_idx = find_child_named(&pkg_doc, ch_root, &opf_pkg)
        .ok_or_else(|| Error::format("Invalid EPUB package namespace"))?;

    let opf_meta = format!("{OPF_NS}|metadata");
    let opf_manifest = format!("{OPF_NS}|manifest");
    let mut metadata_idx = None;
    let mut manifest_idx = None;
    let mut child = pkg_doc.nodes[root_idx].first_child;
    while let Some(ci) = child {
        let name = pkg_doc.nodes[ci].name.as_deref();
        if name == Some(opf_meta.as_str()) {
            if metadata_idx.is_some() {
                return Err(Error::format("Duplicate EPUB metadata element"));
            }
            metadata_idx = Some(ci);
        } else if name == Some(opf_manifest.as_str()) {
            if manifest_idx.is_some() {
                return Err(Error::format("Duplicate EPUB manifest element"));
            }
            manifest_idx = Some(ci);
        }
        child = pkg_doc.nodes[ci].next_sibling;
    }
    let (Some(metadata_idx), Some(manifest_idx)) = (metadata_idx, manifest_idx) else {
        return Err(Error::format("Missing EPUB metadata or manifest"));
    };

    if (!changes.is_empty() || cover.is_some_and(|c| c.data.is_some()))
        && pkg_doc
            .nodes
            .iter()
            .any(|n| n.attribute(XML_BASE_KEY).is_some())
    {
        return Err(Error::format(
            "EPUB metadata/cover editing does not support element base URIs",
        ));
    }

    let version3 = pkg_doc.nodes[root_idx]
        .attribute("version")
        .is_some_and(|v| v.starts_with('3'));
    let plan = build_metadata_plan(
        &pkg_doc,
        metadata_idx,
        &package_path,
        changes,
        cover,
        control,
    )?;

    let mut cover_id = String::new();
    let mut cover_href = String::new();
    let mut cover_path = String::new();
    let mut new_cover = false;

    if let Some(cov) = cover
        && let Some(cov_bytes) = cov.data
    {
        let _ = cov_bytes;
        let opf_meta_el = format!("{OPF_NS}|meta");
        let mut hint: Option<&str> = None;
        for prop in &plan {
            let n = &pkg_doc.nodes[prop.node_idx];
            if n.name.as_deref() == Some(opf_meta_el.as_str())
                && n.attribute("name") == Some("cover")
            {
                let val = n
                    .attribute("content")
                    .ok_or_else(|| Error::format("Conflicting EPUB cover metadata"))?;
                if let Some(prev) = hint
                    && prev != val
                {
                    return Err(Error::format("Conflicting EPUB cover metadata"));
                }
                hint = Some(val);
            }
        }
        let opf_item = format!("{OPF_NS}|item");
        let mut cover_node: Option<usize> = None;
        let mut ci = pkg_doc.nodes[manifest_idx].first_child;
        while let Some(idx) = ci {
            let item = &pkg_doc.nodes[idx];
            if item.name.as_deref() == Some(opf_item.as_str())
                && (has_token(item.attribute("properties"), "cover-image")
                    || (hint.is_some() && item.attribute("id") == hint))
            {
                if cover_node.is_some() {
                    return Err(Error::format("Ambiguous EPUB cover resource"));
                }
                cover_node = Some(idx);
            }
            ci = item.next_sibling;
        }
        if let Some(h) = hint
            && cover_node.is_none_or(|idx| pkg_doc.nodes[idx].attribute("id") != Some(h))
        {
            return Err(Error::format(
                "Missing or conflicting EPUB cover manifest item",
            ));
        }
        if let Some(idx) = cover_node {
            let item = &pkg_doc.nodes[idx];
            let id = item
                .attribute("id")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::format("Invalid EPUB cover manifest resource"))?;
            let href = item
                .attribute("href")
                .ok_or_else(|| Error::format("Invalid EPUB cover manifest resource"))?;
            let media = item
                .attribute("media-type")
                .ok_or_else(|| Error::format("Invalid EPUB cover manifest resource"))?;
            if !media.starts_with("image/") {
                return Err(Error::format("Invalid EPUB cover manifest resource"));
            }
            let resolved = resolve_path(&package_path, href)
                .ok_or_else(|| Error::format("Invalid EPUB cover manifest resource"))?;
            if !has_zip_member(&input, &resolved) {
                return Err(Error::format("Invalid EPUB cover manifest resource"));
            }
            if resolved == package_path
                || resolved == "mimetype"
                || resolved.starts_with("META-INF/")
            {
                return Err(Error::format(
                    "EPUB cover cannot replace a reserved package member",
                ));
            }
            if pkg_doc
                .nodes
                .iter()
                .enumerate()
                .any(|(j, n)| j != idx && n.attribute("id") == Some(id))
            {
                return Err(Error::format("Duplicate EPUB cover ID"));
            }
            id.clone_into(&mut cover_id);
            cover_path = resolved;
        } else {
            let ext = if cov.media_type == Some("image/png") {
                "png"
            } else {
                "jpg"
            };
            let mut chosen = None;
            for i in 0..256usize {
                let cid = format!("exreader-cover-{i}");
                let href = format!("exreader-cover-{i}.{ext}");
                let resolved = resolve_path(&package_path, &href)
                    .ok_or_else(|| Error::limit("EPUB cover path exceeds limits"))?;
                let id_used = pkg_doc
                    .nodes
                    .iter()
                    .any(|n| n.attribute("id") == Some(cid.as_str()));
                if !id_used && !has_zip_member(&input, &resolved) {
                    chosen = Some((cid, href, resolved));
                    break;
                }
            }
            let Some((cid, href, resolved)) = chosen else {
                return Err(Error::limit("No unused EPUB cover resource name"));
            };
            cover_id = cid;
            cover_href = href;
            cover_path = resolved;
            new_cover = true;
        }
        check_encryption(&mut input, &cover_path, &mut expanded, total_cap)?;
    }

    let xml_str = decode_xml_bytes(&pkg_bytes)?;
    reject_xml_entities(&xml_str)?;
    let rewritten = rewrite_package_xml(
        &xml_str,
        &pkg_doc,
        changes,
        &plan,
        cover,
        &cover_id,
        &cover_href,
        &cover_path,
        &package_path,
        new_cover,
        version3,
        control,
    )?;

    let mut out_cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut out_cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("mimetype", stored)
            .map_err(|err| Error::limit(format!("Cannot write EPUB mimetype: {err}")))?;
        zip.write_all(b"application/epub+zip")
            .map_err(|err| Error::limit(format!("Cannot write EPUB mimetype: {err}")))?;
        let mut approx_written: u64 = 20;
        for (i, name) in names.iter().enumerate() {
            if name == "mimetype" {
                continue;
            }
            poll_control(control, Stage::Export, i as u64, files as u64)?;
            if name == &package_path {
                zip.start_file(name, deflated)
                    .map_err(|err| Error::limit(format!("Cannot write EPUB package: {err}")))?;
                zip.write_all(&rewritten)
                    .map_err(|err| Error::limit(format!("Cannot write EPUB package: {err}")))?;
                approx_written = approx_written.saturating_add(rewritten.len() as u64);
            } else if let Some(cov) = cover
                && let Some(cov_bytes) = cov.data
                && name == &cover_path
            {
                zip.start_file(name, deflated)
                    .map_err(|err| Error::limit(format!("Cannot write EPUB cover: {err}")))?;
                zip.write_all(cov_bytes)
                    .map_err(|err| Error::limit(format!("Cannot write EPUB cover: {err}")))?;
                approx_written = approx_written.saturating_add(cov_bytes.len() as u64);
            } else {
                let raw = input
                    .by_index_raw(i)
                    .map_err(|err| Error::format(format!("Cannot preserve EPUB member: {err}")))?;
                approx_written = approx_written.saturating_add(raw.compressed_size());
                zip.raw_copy_file(raw)
                    .map_err(|err| Error::format(format!("Cannot preserve EPUB member: {err}")))?;
            }
            if approx_written > Limits::MAX_INPUT {
                return Err(Error::limit("Written EPUB exceeds 128 MiB"));
            }
        }
        if new_cover
            && let Some(cov) = cover
            && let Some(cov_bytes) = cov.data
        {
            zip.start_file(&cover_path, deflated)
                .map_err(|err| Error::limit(format!("Cannot write EPUB cover: {err}")))?;
            zip.write_all(cov_bytes)
                .map_err(|err| Error::limit(format!("Cannot write EPUB cover: {err}")))?;
        }
        zip.finish()
            .map_err(|err| Error::limit(format!("Cannot finalize EPUB output: {err}")))?;
    }
    let out = out_cursor.into_inner();
    if out.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("Written EPUB exceeds 128 MiB"));
    }
    check_cancelled(control)?;
    Ok(out)
}

struct PropertyPlan {
    node_idx: usize,
    change: Option<usize>,
    refines: Option<usize>,
    skip: bool,
}

fn find_child_named(doc: &Document, parent: usize, expanded: &str) -> Option<usize> {
    let mut ci = doc.nodes[parent].first_child;
    while let Some(idx) = ci {
        if doc.nodes[idx].name.as_deref() == Some(expanded) {
            return Some(idx);
        }
        ci = doc.nodes[idx].next_sibling;
    }
    None
}

fn build_metadata_plan(
    doc: &Document,
    metadata_idx: usize,
    package_path: &str,
    changes: &[(&str, Option<&str>)],
    cover: Option<&EpubCover<'_>>,
    control: Option<&Control<'_>>,
) -> Result<Vec<PropertyPlan>> {
    let dc_prefix = format!("{DC_NS}|");
    let opf_meta = format!("{OPF_NS}|meta");
    let mut plan = Vec::new();
    let mut ci = doc.nodes[metadata_idx].first_child;
    while let Some(idx) = ci {
        let node = &doc.nodes[idx];
        if node.kind != NodeKind::Text {
            if plan.len() >= MAX_METADATA_PROPERTIES {
                return Err(Error::limit("EPUB metadata exceeds 4096 properties"));
            }
            let change = node
                .name
                .as_deref()
                .and_then(|n| n.strip_prefix(&dc_prefix))
                .and_then(|local| {
                    changes
                        .iter()
                        .position(|&(k, _)| k.strip_prefix(DCT_NS) == Some(local))
                });
            let mut skip = change.is_some();
            if cover.is_some()
                && node.name.as_deref() == Some(opf_meta.as_str())
                && node.attribute("name") == Some("cover")
            {
                skip = true;
            }
            plan.push(PropertyPlan {
                node_idx: idx,
                change,
                refines: None,
                skip,
            });
        }
        ci = node.next_sibling;
    }

    let mut queue = VecDeque::new();
    for i in 0..plan.len() {
        check_cancelled(control)?;
        if plan[i].skip {
            queue.push_back(i);
        }
        if let Some(ref_val) = doc.nodes[plan[i].node_idx].attribute("refines")
            && let Some(hash_pos) = ref_val.find('#')
            && resolve_path(package_path, ref_val).as_deref() == Some(package_path)
        {
            let frag = &ref_val[hash_pos + 1..];
            let decoded = uri_decode(frag)
                .ok_or_else(|| Error::format("Invalid EPUB metadata refinement fragment"))?;
            let mut found = None;
            for (j, item) in plan.iter().enumerate() {
                if doc.nodes[item.node_idx].attribute("id") == Some(decoded.as_str()) {
                    if found.is_some() {
                        return Err(Error::format("Ambiguous EPUB metadata refinement ID"));
                    }
                    found = Some(j);
                }
            }
            plan[i].refines = found;
        }
    }

    while let Some(removed) = queue.pop_front() {
        for (i, entry) in plan.iter_mut().enumerate() {
            if !entry.skip && entry.refines == Some(removed) {
                entry.skip = true;
                queue.push_back(i);
            }
        }
    }
    Ok(plan)
}

fn check_encryption(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    cover_path: &str,
    expanded: &mut usize,
    total_cap: usize,
) -> Result<()> {
    if !has_zip_member(zip, "META-INF/encryption.xml") {
        return Ok(());
    }
    let bytes = read_zip_member(
        zip,
        "META-INF/encryption.xml",
        MAX_PACKAGE_XML_BYTES,
        expanded,
        total_cap,
    )?;
    let tree = parse_xml_memory_tree(&bytes, "encryption")?;
    if tree
        .nodes
        .iter()
        .any(|n| n.attribute(XML_BASE_KEY).is_some())
    {
        return Err(Error::format(
            "EPUB encrypted resource base URIs are unsupported for cover editing",
        ));
    }
    let cipher_ref = format!("{XMLENC_NS}|CipherReference");
    for node in &tree.nodes {
        if node.name.as_deref() == Some(cipher_ref.as_str()) {
            let uri = node
                .attribute("URI")
                .ok_or_else(|| Error::format("Unsupported EPUB encrypted resource URI"))?;
            let resolved = resolve_path("", uri)
                .ok_or_else(|| Error::format("Unsupported EPUB encrypted resource URI"))?;
            if resolved == cover_path {
                return Err(Error::format("Encrypted EPUB cover cannot be replaced"));
            }
        }
    }
    Ok(())
}

struct XmlRewriter<'a> {
    raw: &'a str,
    pkg_doc: &'a Document,
    changes: &'a [(&'a str, Option<&'a str>)],
    plan: &'a [PropertyPlan],
    property_at: usize,
    cover: Option<&'a EpubCover<'a>>,
    cover_id: &'a str,
    cover_href: &'a str,
    cover_path: &'a str,
    package_path: &'a str,
    new_cover: bool,
    version3: bool,
    control: Option<&'a Control<'a>>,
    out: Vec<u8>,
}

impl XmlRewriter<'_> {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_WRITTEN_PACKAGE_BYTES.saturating_sub(self.out.len()) {
            return Err(Error::limit("Written EPUB package exceeds 8 MiB"));
        }
        self.out.extend_from_slice(bytes);
        Ok(())
    }

    fn append_str(&mut self, s: &str) -> Result<()> {
        self.append(s.as_bytes())
    }

    fn append_escaped(&mut self, text: &str) -> Result<()> {
        let mut start = 0usize;
        for (i, ch) in text.char_indices() {
            let repl = match ch {
                '&' => "&amp;",
                '<' => "&lt;",
                '>' => "&gt;",
                '"' => "&quot;",
                '\r' => "&#13;",
                '\n' => "&#10;",
                '\t' => "&#9;",
                _ => continue,
            };
            self.append_str(&text[start..i])?;
            self.append_str(repl)?;
            start = i + ch.len_utf8();
        }
        self.append_str(&text[start..])
    }

    fn write_node(
        &mut self,
        node: XmlNode<'_, '_>,
        depth: usize,
        in_meta: bool,
        in_manifest: bool,
    ) -> Result<()> {
        if depth > 256 {
            return Err(Error::limit("EPUB package nesting exceeds 256"));
        }
        if node.is_comment() {
            self.append_str("<!--")?;
            if let Some(t) = node.text() {
                self.append_str(t)?;
            }
            return self.append_str("-->");
        }
        if node.is_pi() {
            if let Some(pi) = node.pi() {
                self.append_str("<?")?;
                self.append_str(pi.target)?;
                if let Some(val) = pi.value
                    && !val.is_empty()
                {
                    self.append_str(" ")?;
                    self.append_str(val)?;
                }
                self.append_str("?>")?;
            }
            return Ok(());
        }
        if node.is_text() {
            if let Some(t) = node.text() {
                self.append_escaped(t)?;
            }
            return Ok(());
        }
        if !node.is_element() {
            return Ok(());
        }

        if in_meta && depth == 3 {
            if self.property_at >= self.plan.len() {
                return Err(Error::format("EPUB metadata traversal mismatch"));
            }
            let skip = self.plan[self.property_at].skip;
            self.property_at += 1;
            if skip {
                return Ok(());
            }
        }

        if depth.is_multiple_of(8) {
            check_cancelled(self.control)?;
        }

        let is_metadata = depth == 2
            && node.tag_name().namespace() == Some(OPF_NS)
            && node.tag_name().name() == "metadata";
        let is_manifest = depth == 2
            && node.tag_name().namespace() == Some(OPF_NS)
            && node.tag_name().name() == "manifest";
        let is_item = self.cover.is_some()
            && in_manifest
            && depth == 3
            && node.tag_name().namespace() == Some(OPF_NS)
            && node.tag_name().name() == "item";

        let raw_el = &self.raw[node.range()];
        let (qname, xmlns_decls, raw_attrs) = parse_opening_tag(raw_el)?;

        let mut selected = false;
        let mut same_resource = false;
        let mut media_type_override = None;
        let mut orig_properties = None;
        if is_item
            && let Some(cov) = self.cover
            && cov.data.is_some()
        {
            selected = node.attribute("id") == Some(self.cover_id);
            if let Some(href) = node.attribute("href") {
                same_resource =
                    resolve_path(self.package_path, href).as_deref() == Some(self.cover_path);
            }
            if same_resource {
                media_type_override = cov.media_type;
            }
        }
        if is_item {
            orig_properties = node.attribute("properties");
        }

        self.append_str("<")?;
        self.append_str(qname)?;
        for (decl_name, decl_val) in xmlns_decls {
            self.append_str(" ")?;
            self.append_str(decl_name)?;
            self.append_str("=\"")?;
            self.append_escaped(&unescape_xml_attr(decl_val))?;
            self.append_str("\"")?;
        }
        for (attr_qname, attr_val) in raw_attrs {
            if is_item && attr_qname == "properties" {
                continue;
            }
            if same_resource && attr_qname == "media-type" {
                continue;
            }
            self.append_str(" ")?;
            self.append_str(attr_qname)?;
            self.append_str("=\"")?;
            self.append_escaped(&unescape_xml_attr(attr_val))?;
            self.append_str("\"")?;
        }
        if is_item {
            let mut props = Vec::new();
            if let Some(existing) = orig_properties {
                for tok in existing.split([' ', '\t', '\r', '\n']) {
                    if !tok.is_empty() && tok != "cover-image" {
                        props.push(tok);
                    }
                }
            }
            if selected && self.version3 {
                props.push("cover-image");
            }
            if !props.is_empty() {
                self.append_str(" properties=\"")?;
                self.append_escaped(&props.join(" "))?;
                self.append_str("\"")?;
            }
        }
        if let Some(mt) = media_type_override {
            self.append_str(" media-type=\"")?;
            self.append_escaped(mt)?;
            self.append_str("\"")?;
        }
        self.append_str(">")?;

        for ch in node.children() {
            self.write_node(ch, depth + 1, is_metadata, is_manifest)?;
        }

        if is_metadata {
            self.write_replacements()?;
        }
        if is_manifest
            && self.new_cover
            && let Some(cov) = self.cover
            && cov.data.is_some()
        {
            self.append_str("<item xmlns=\"")?;
            self.append_str(OPF_NS)?;
            self.append_str("\" id=\"")?;
            self.append_escaped(self.cover_id)?;
            self.append_str("\" href=\"")?;
            self.append_escaped(self.cover_href)?;
            self.append_str("\" media-type=\"")?;
            self.append_escaped(cov.media_type.unwrap_or("image/png"))?;
            self.append_str("\"")?;
            if self.version3 {
                self.append_str(" properties=\"cover-image\"")?;
            }
            self.append_str("/>")?;
        }

        self.append_str("</")?;
        self.append_str(qname)?;
        self.append_str(">")
    }

    fn write_replacements(&mut self) -> Result<()> {
        for (i, &(key, value)) in self.changes.iter().enumerate() {
            if let Some(val) = value {
                let local = key.strip_prefix(DCT_NS).unwrap_or(key);
                let id = self
                    .plan
                    .iter()
                    .find(|p| p.change == Some(i))
                    .and_then(|p| self.pkg_doc.nodes[p.node_idx].attribute("id"));
                self.append_str("<dc:")?;
                self.append_str(local)?;
                self.append_str(" xmlns:dc=\"")?;
                self.append_str(DC_NS)?;
                self.append_str("\"")?;
                if let Some(id_val) = id {
                    self.append_str(" id=\"")?;
                    self.append_escaped(id_val)?;
                    self.append_str("\"")?;
                }
                self.append_str(">")?;
                self.append_escaped(val)?;
                self.append_str("</dc:")?;
                self.append_str(local)?;
                self.append_str(">")?;
            }
        }
        if let Some(cov) = self.cover
            && cov.data.is_some()
        {
            self.append_str("<meta xmlns=\"")?;
            self.append_str(OPF_NS)?;
            self.append_str("\" name=\"cover\" content=\"")?;
            self.append_escaped(self.cover_id)?;
            self.append_str("\"/>")?;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn rewrite_package_xml(
    raw: &str,
    pkg_doc: &Document,
    changes: &[(&str, Option<&str>)],
    plan: &[PropertyPlan],
    cover: Option<&EpubCover<'_>>,
    cover_id: &str,
    cover_href: &str,
    cover_path: &str,
    package_path: &str,
    new_cover: bool,
    version3: bool,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    let opts = ParsingOptions {
        allow_dtd: false,
        nodes_limit: Limits::MAX_NODES as u32,
        entity_resolver: None,
    };
    let doc = XmlDoc::parse_with_options(raw, opts)
        .map_err(|err| Error::format(format!("Invalid EPUB package XML: {err}")))?;
    poll_control(control, Stage::Export, 0, raw.len() as u64)?;
    let mut writer = XmlRewriter {
        raw,
        pkg_doc,
        changes,
        plan,
        property_at: 0,
        cover,
        cover_id,
        cover_href,
        cover_path,
        package_path,
        new_cover,
        version3,
        control,
        out: Vec::with_capacity(raw.len().min(MAX_WRITTEN_PACKAGE_BYTES)),
    };
    writer.append_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>")?;
    for ch in doc.root().children() {
        writer.write_node(ch, 1, false, false)?;
    }
    Ok(writer.out)
}

type TagParts<'a> = (&'a str, Vec<(&'a str, &'a str)>, Vec<(&'a str, &'a str)>);

fn parse_opening_tag(raw_el: &str) -> Result<TagParts<'_>> {
    let bytes = raw_el.as_bytes();
    if bytes.first() != Some(&b'<') {
        return Err(Error::format("Invalid EPUB package XML"));
    }
    let mut i = 1usize;
    let name_start = i;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' && bytes[i] != b'>'
    {
        i += 1;
    }
    let qname = &raw_el[name_start..i];
    let mut xmlns_decls = Vec::new();
    let mut attrs = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' || bytes[i] == b'/' {
            break;
        }
        let a_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let a_name = &raw_el[a_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            return Err(Error::format("Invalid EPUB package XML attribute"));
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            return Err(Error::format("Invalid EPUB package XML attribute quote"));
        }
        let q = bytes[i];
        i += 1;
        let v_start = i;
        while i < bytes.len() && bytes[i] != q {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(Error::format("Unterminated EPUB package XML attribute"));
        }
        let a_val = &raw_el[v_start..i];
        i += 1;
        if a_name == "xmlns" || a_name.starts_with("xmlns:") {
            xmlns_decls.push((a_name, a_val));
        } else {
            attrs.push((a_name, a_val));
        }
    }
    Ok((qname, xmlns_decls, attrs))
}

fn unescape_xml_attr(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let Some(semi) = rest.find(';') else {
            out.push('&');
            break;
        };
        let ent = &rest[..semi];
        rest = &rest[semi + 1..];
        match ent {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            s if s.starts_with("#x") || s.starts_with("#X") => {
                if let Ok(cp) = u32::from_str_radix(&s[2..], 16)
                    && let Some(ch) = char::from_u32(cp)
                {
                    out.push(ch);
                }
            }
            s if s.starts_with('#') => {
                if let Ok(cp) = s[1..].parse::<u32>()
                    && let Some(ch) = char::from_u32(cp)
                {
                    out.push(ch);
                }
            }
            other => {
                out.push('&');
                out.push_str(other);
                out.push(';');
            }
        }
    }
    out.push_str(rest);
    out
}
