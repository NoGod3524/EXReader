// SPDX-License-Identifier: MIT

//! EPUB 3 `nav` XHTML and EPUB 2 / MOBI / KF8 NCX navigation parsing
//! mirroring `src/navigation.c`.

use exreader_core::document::{DocNavigation, Document, EPUB_NS, NodeKind, local_name};
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::text::{has_token, link_case_equal, resolve_path};

use crate::xml::parse_xml_memory_tree;

const MAX_NAV_ENTRIES: usize = 10_000;
const MAX_NAV_LABEL_BYTES: usize = 65_536;
const MAX_NAV_DEPTH: usize = 260;

/// Read every authored navigation entry of a document (`exr_document_navigation`).
///
/// EPUB 3 `nav` lists are reported as written, including page lists and
/// license-only lists; the NCX is used only when no `nav` entry exists.
pub fn document_navigation(
    doc: &Document,
    control: Option<&Control<'_>>,
) -> Result<Vec<DocNavigation>> {
    read_navigation(doc, false, control)
}

/// Parse authored EPUB navigation (`properties="nav"` XHTML or NCX `navMap`/`pageList`/`navList`).
///
/// Mirrors `exr_epub_navigation_details`: prefers EPUB 3 `nav` with a real TOC
/// (ignoring license-only `nav` so NCX can take over), then falls back to NCX.
pub fn parse_epub_navigation(doc: &Document) -> Result<Vec<DocNavigation>> {
    parse_epub_navigation_with_control(doc, None)
}

/// Parse authored EPUB navigation with cooperative cancellation.
pub fn parse_epub_navigation_with_control(
    doc: &Document,
    control: Option<&Control<'_>>,
) -> Result<Vec<DocNavigation>> {
    read_navigation(doc, true, control)
}

fn read_navigation(
    doc: &Document,
    require_toc: bool,
    control: Option<&Control<'_>>,
) -> Result<Vec<DocNavigation>> {
    check_cancelled(control)?;
    let epub_type_key = format!("{EPUB_NS}type");
    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    let mut fallback_ncx = None;

    for (i, res) in doc.resources.iter().enumerate() {
        if has_token(Some(&res.properties), "nav") {
            let bytes = doc.resource_bytes(i)?;
            let nav_doc = parse_xml_memory_tree(&bytes, "html")?;
            parse_nav_xhtml(
                doc,
                &nav_doc,
                &res.path,
                &epub_type_key,
                &mut entries,
                &mut total_bytes,
                control,
            )?;
        }
        if fallback_ncx.is_none() && res.media_type == "application/x-dtbncx+xml" {
            fallback_ncx = Some(i);
        }
    }

    let has_real_toc = !require_toc
        || entries.iter().any(|v| {
            has_token(Some(&v.role), "toc")
                && !v.href.is_empty()
                && !v.label.contains("LICENSE")
                && !v.label.contains("License")
                && !v.label.contains("license")
                && !v.label.contains("许可证")
        });
    if !has_real_toc {
        entries.clear();
        total_bytes = 0;
    }

    if entries.is_empty() {
        let ncx_res = if doc.has_ncx {
            match doc.ncx_resource {
                Some(idx) => Some(idx),
                None => {
                    return Err(Error::format("Referenced NCX resource is missing"));
                }
            }
        } else {
            fallback_ncx
        };
        if let Some(ri) = ncx_res {
            let bytes = doc.resource_bytes(ri)?;
            let base = &doc.resources[ri].path;
            let ncx_doc = parse_xml_memory_tree(&bytes, "ncx")?;
            parse_ncx_doc(doc, &ncx_doc, base, &mut entries, &mut total_bytes, control)?;
        }
    }
    check_cancelled(control)?;
    Ok(entries)
}

/// Parse an NCX XML buffer directly into [`DocNavigation`] entries (used by MOBI/KF8 too).
pub fn parse_ncx_bytes(doc: &Document, bytes: &[u8], base: &str) -> Result<Vec<DocNavigation>> {
    let ncx_doc = parse_xml_memory_tree(bytes, "ncx")?;
    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    parse_ncx_doc(doc, &ncx_doc, base, &mut entries, &mut total_bytes, None)?;
    Ok(entries)
}

#[allow(clippy::too_many_arguments)]
fn parse_nav_xhtml(
    owner: &Document,
    nav_doc: &Document,
    base: &str,
    epub_type_key: &str,
    entries: &mut Vec<DocNavigation>,
    total_bytes: &mut usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let mut visited = 0usize;
    for (i, node) in nav_doc.nodes.iter().enumerate() {
        if node.name.as_deref().map(local_name) != Some("nav") {
            continue;
        }
        let role = if let Some(t) = node.attribute(epub_type_key) {
            t
        } else if let Some(r) = node.attribute("role") {
            if has_token(Some(r), "doc-toc") {
                "toc"
            } else if has_token(Some(r), "doc-pagelist") {
                "page-list"
            } else {
                r
            }
        } else {
            "toc"
        };
        walk_nav(
            owner,
            nav_doc,
            i,
            None,
            base,
            role,
            false,
            0,
            &mut visited,
            entries,
            total_bytes,
            control,
        )?;
    }
    Ok(())
}

fn parse_ncx_doc(
    owner: &Document,
    ncx_doc: &Document,
    base: &str,
    entries: &mut Vec<DocNavigation>,
    total_bytes: &mut usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let mut visited = 0usize;
    walk_nav(
        owner,
        ncx_doc,
        0,
        None,
        base,
        "",
        true,
        0,
        &mut visited,
        entries,
        total_bytes,
        control,
    )
}

#[allow(clippy::too_many_arguments)]
fn walk_nav<'a>(
    owner: &Document,
    d: &'a Document,
    node_idx: usize,
    mut parent: Option<usize>,
    base: &str,
    mut role: &'a str,
    ncx: bool,
    depth: usize,
    visited: &mut usize,
    entries: &mut Vec<DocNavigation>,
    total_bytes: &mut usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if (*visited).is_multiple_of(256) {
        check_cancelled(control)?;
    }
    *visited += 1;
    if depth > MAX_NAV_DEPTH {
        return Err(Error::limit("Navigation nesting exceeds limit"));
    }
    let node = &d.nodes[node_idx];
    let tag = node.name.as_deref().map_or("", local_name);
    if !ncx && depth > 0 && tag == "nav" {
        return Ok(());
    }
    if ncx {
        if tag == "navMap" {
            role = "toc";
        } else if tag == "pageList" {
            role = "page-list";
        } else if tag == "navList" {
            let cls = node.attribute("class").unwrap_or("");
            role = if cls.is_empty() { "nav-list" } else { cls };
        }
    }
    let is_item = if ncx {
        matches!(tag, "navPoint" | "pageTarget" | "navTarget")
    } else {
        tag == "li"
    };
    if is_item {
        let entry_idx = push_nav_item(
            owner,
            d,
            node_idx,
            parent,
            base,
            role,
            ncx,
            entries,
            total_bytes,
        )?;
        parent = Some(entry_idx);
    }
    let mut child = node.first_child;
    while let Some(ci) = child {
        walk_nav(
            owner,
            d,
            ci,
            parent,
            base,
            role,
            ncx,
            depth + 1,
            visited,
            entries,
            total_bytes,
            control,
        )?;
        child = d.nodes[ci].next_sibling;
    }
    Ok(())
}

fn is_excluded_nav_tag(tag: &str) -> bool {
    matches!(
        tag,
        "ol" | "ul" | "li" | "navPoint" | "pageTarget" | "navTarget"
    )
}

fn find_nav_descendant(d: &Document, node_idx: usize, wanted: &str, depth: usize) -> Option<usize> {
    if depth > MAX_NAV_DEPTH {
        return None;
    }
    let node = &d.nodes[node_idx];
    let tag = node.name.as_deref().map_or("", local_name);
    if depth > 0 && is_excluded_nav_tag(tag) {
        return None;
    }
    if tag == wanted {
        return Some(node_idx);
    }
    let mut child = node.first_child;
    while let Some(ci) = child {
        if let Some(found) = find_nav_descendant(d, ci, wanted, depth + 1) {
            return Some(found);
        }
        child = d.nodes[ci].next_sibling;
    }
    None
}

fn collect_label_text(
    d: &Document,
    node_idx: usize,
    out: &mut String,
    need_space: &mut bool,
    depth: usize,
) -> Result<()> {
    if depth > MAX_NAV_DEPTH {
        return Err(Error::limit("Navigation nesting exceeds limit"));
    }
    let v = &d.nodes[node_idx];
    let tag = v.name.as_deref().map_or("", local_name);
    if (depth > 0 && is_excluded_nav_tag(tag))
        || matches!(tag, "script" | "style")
        || v.attribute("hidden").is_some()
    {
        return Ok(());
    }
    if v.kind == NodeKind::Text
        && let Some(s) = v.text.as_deref()
    {
        for ch in s.chars() {
            if matches!(ch, ' ' | '\n' | '\r' | '\t') {
                if !out.is_empty() {
                    *need_space = true;
                }
                continue;
            }
            let extra = usize::from(*need_space) + ch.len_utf8();
            if out.len() + extra >= MAX_NAV_LABEL_BYTES {
                return Err(Error::limit("Navigation label exceeds 64 KiB"));
            }
            if *need_space {
                out.push(' ');
                *need_space = false;
            }
            out.push(ch);
        }
    }
    let mut child = v.first_child;
    while let Some(ci) = child {
        collect_label_text(d, ci, out, need_space, depth + 1)?;
        child = d.nodes[ci].next_sibling;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_nav_item(
    owner: &Document,
    d: &Document,
    node_idx: usize,
    parent: Option<usize>,
    base: &str,
    role: &str,
    ncx: bool,
    entries: &mut Vec<DocNavigation>,
    total_bytes: &mut usize,
) -> Result<usize> {
    if entries.len() >= MAX_NAV_ENTRIES {
        return Err(Error::limit("Navigation exceeds 10000 entries"));
    }
    let (label_node, href) = if ncx {
        let label = find_nav_descendant(d, node_idx, "navLabel", 0);
        let content = find_nav_descendant(d, node_idx, "content", 0);
        let src = content.and_then(|ci| d.nodes[ci].attribute("src"));
        (label, src)
    } else {
        let link = find_nav_descendant(d, node_idx, "a", 0);
        let label = link
            .or_else(|| find_nav_descendant(d, node_idx, "span", 0))
            .or(Some(node_idx));
        let href = link.and_then(|li| d.nodes[li].attribute("href"));
        (label, href)
    };
    let mut text = String::new();
    let mut need_space = false;
    if let Some(ln) = label_node {
        collect_label_text(d, ln, &mut text, &mut need_space, 0)?;
    }
    let label = if text.is_empty() {
        label_node
            .and_then(|ln| d.nodes[ln].attribute("aria-label"))
            .unwrap_or("")
            .to_owned()
    } else {
        text
    };
    let href_s = href.unwrap_or("");
    if href_s.len() > 2046 || base.len() > 2046 || role.len() > 256 {
        return Err(Error::limit("Navigation metadata exceeds limit"));
    }
    let add = label.len() + href_s.len() + base.len() + role.len() + 4;
    if add > Limits::MAX_TEXT.saturating_sub(*total_bytes) {
        return Err(Error::limit("Navigation metadata exceeds limit"));
    }
    *total_bytes += add;
    let part = resolve_nav_part(owner, base, href_s);
    let play_order = if ncx {
        d.nodes[node_idx]
            .attribute("playOrder")
            .and_then(|s| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then_some(s))
            .and_then(|s| s.parse::<usize>().ok())
    } else {
        None
    };
    let idx = entries.len();
    entries.push(DocNavigation {
        parent,
        part,
        label,
        href: href_s.to_owned(),
        base: base.to_owned(),
        role: role.to_owned(),
        play_order,
    });
    Ok(idx)
}

fn resolve_nav_part(owner: &Document, base: &str, href: &str) -> Option<usize> {
    if href.is_empty() {
        return None;
    }
    let path = resolve_path(base, href)?;
    let mut exact_match = None;
    let mut exact_count = 0usize;
    for (i, ch) in owner.chapters.iter().enumerate() {
        if ch.path == path {
            exact_match = Some(i);
            exact_count += 1;
        }
    }
    if exact_count > 0 {
        return (exact_count == 1).then_some(exact_match).flatten();
    }
    let mut ci_match = None;
    let mut ci_count = 0usize;
    for (i, ch) in owner.chapters.iter().enumerate() {
        if link_case_equal(&ch.path, &path) {
            ci_match = Some(i);
            ci_count += 1;
        }
    }
    (ci_count == 1).then_some(ci_match).flatten()
}
