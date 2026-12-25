// SPDX-License-Identifier: MIT

//! EPUB 3 Media Overlay (SMIL) parsing mirroring `src/media_overlay.c`.

use std::collections::HashMap;

use exreader_core::document::{Document, MediaOverlay, NodeKind, OverlayClip, local_name};
use exreader_core::error::{Control, Error, Result, check_cancelled};
use exreader_core::text::{parse_decimal_prefix, resolve_path, uri_decode};

use crate::xml::parse_xml_memory_tree;

/// Parse all declared EPUB 3 `media-overlay` SMIL files referenced by manifest items.
pub fn parse_media_overlays(doc: &Document, package: &Document) -> Result<Vec<MediaOverlay>> {
    let mut overlays = Vec::new();
    let mut active_class = String::new();
    let mut playback_active_class = String::new();

    for node in &package.nodes {
        if node.kind == NodeKind::Text
            || node.name.as_deref().map(local_name) != Some("meta")
            || node.attribute("refines").is_some()
        {
            continue;
        }
        let Some(prop) = node.attribute("property") else {
            continue;
        };
        if prop == "media:active-class" {
            node_first_text(package, node).clone_into(&mut active_class);
        } else if prop == "media:playback-active-class" {
            node_first_text(package, node).clone_into(&mut playback_active_class);
        }
    }

    for (ch_idx, ch) in doc.chapters.iter().enumerate() {
        let Some(res_idx) = ch.resource else {
            continue;
        };
        let item_id = &doc.resources[res_idx].id;
        let overlay_id = package.nodes.iter().find_map(|n| {
            if n.kind != NodeKind::Text
                && n.name.as_deref().map(local_name) == Some("item")
                && n.attribute("id") == Some(item_id.as_str())
            {
                n.attribute("media-overlay")
            } else {
                None
            }
        });
        let Some(overlay_id) = overlay_id else {
            continue;
        };
        let Some(smil_res) = doc.resources.iter().position(|r| r.id == overlay_id) else {
            return Err(Error::format(
                "media-overlay refers to an item that is not in the manifest",
            ));
        };
        let smil_path = doc.resources[smil_res].path.clone();
        let ref_attr = format!("#{overlay_id}");
        let duration_ms = package
            .nodes
            .iter()
            .find_map(|n| {
                if n.kind != NodeKind::Text
                    && n.name.as_deref().map(local_name) == Some("meta")
                    && n.attribute("property") == Some("media:duration")
                    && n.attribute("refines") == Some(ref_attr.as_str())
                {
                    parse_smil_clock_ms(node_first_text(package, n))
                } else {
                    None
                }
            })
            .unwrap_or(-1);
        let smil_bytes = doc.resource_bytes(smil_res).map_err(|_| {
            Error::format(format!(
                "Media overlay file is missing or unreadable: {smil_path}"
            ))
        })?;
        let smil_doc = parse_xml_memory_tree(&smil_bytes, "smil").map_err(|_| {
            Error::format(format!(
                "Media overlay is not well-formed SMIL: {smil_path}"
            ))
        })?;
        let mut overlay = MediaOverlay {
            chapter: ch_idx,
            smil_path: smil_path.clone(),
            duration_ms,
            active_class: active_class.clone(),
            playback_active_class: playback_active_class.clone(),
            clips: Vec::new(),
            missing_audio: 0,
            unresolved_text: 0,
        };
        walk_smil_eager(doc, &smil_doc, &smil_path, 0, 0, &mut overlay)?;
        overlays.push(overlay);
    }
    Ok(overlays)
}

/// Parse only the declared media overlay of `part`, loading referenced text
/// parts lazily through `load_part`. Returns `Ok(None)` when the part declares
/// no overlay, and a readable `Status::Format` diagnostic when a declared
/// overlay item or SMIL document is missing or malformed.
pub fn parse_media_overlay_for_part(
    index: &Document,
    package: &Document,
    part: usize,
    mut load_part: impl FnMut(usize, Option<&Control<'_>>) -> Result<Document>,
    control: Option<&Control<'_>>,
) -> Result<Option<MediaOverlay>> {
    check_cancelled(control)?;
    let Some(chapter) = index.chapters.get(part) else {
        return Err(Error::argument("Part is outside the publication"));
    };
    let Some(res_idx) = chapter.resource else {
        return Ok(None);
    };
    let Some(item_id) = index.resources.get(res_idx).map(|r| r.id.as_str()) else {
        return Ok(None);
    };
    let overlay_id = find_overlay_id(package, item_id);
    let Some(overlay_id) = overlay_id else {
        return Ok(None);
    };
    let Some(smil_res) = index.resources.iter().position(|r| r.id == overlay_id) else {
        return Err(Error::format(
            "media-overlay refers to an item that is not in the manifest",
        ));
    };
    let smil_path = index.resources[smil_res].path.clone();
    let mut active_class = String::new();
    let mut playback_active_class = String::new();
    let ref_attr = format!("#{overlay_id}");
    let mut duration_ms = -1i64;
    for node in &package.nodes {
        if node.kind == NodeKind::Text || node.name.as_deref().map(local_name) != Some("meta") {
            continue;
        }
        let Some(prop) = node.attribute("property") else {
            continue;
        };
        let Some(refines) = node.attribute("refines") else {
            if prop == "media:active-class" {
                node_first_text(package, node).clone_into(&mut active_class);
            } else if prop == "media:playback-active-class" {
                node_first_text(package, node).clone_into(&mut playback_active_class);
            }
            continue;
        };
        if prop == "media:duration"
            && refines == ref_attr
            && let Some(ms) = parse_smil_clock_ms(node_first_text(package, node))
        {
            duration_ms = ms;
        }
    }
    let smil_bytes = index.resource_bytes(smil_res).map_err(|_| {
        Error::format(format!(
            "Media overlay file is missing or unreadable: {smil_path}"
        ))
    })?;
    let smil_doc = parse_xml_memory_tree(&smil_bytes, "smil").map_err(|_| {
        Error::format(format!(
            "Media overlay is not well-formed SMIL: {smil_path}"
        ))
    })?;
    let mut overlay = MediaOverlay {
        chapter: part,
        smil_path: smil_path.clone(),
        duration_ms,
        active_class,
        playback_active_class,
        clips: Vec::new(),
        missing_audio: 0,
        unresolved_text: 0,
    };
    let mut cache: HashMap<usize, Option<Document>> = HashMap::new();
    walk_smil_lazy(
        index,
        &smil_doc,
        &smil_path,
        0,
        0,
        &mut overlay,
        &mut cache,
        &mut load_part,
        control,
    )?;
    Ok(Some(overlay))
}

fn find_overlay_id(package: &Document, item_id: &str) -> Option<String> {
    package.nodes.iter().find_map(|n| {
        if n.kind != NodeKind::Text
            && n.name.as_deref().map(local_name) == Some("item")
            && n.attribute("id") == Some(item_id)
        {
            n.attribute("media-overlay").map(str::to_owned)
        } else {
            None
        }
    })
}

/// Parse a SMIL clock value into milliseconds (`None` when malformed).
pub fn parse_smil_clock_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let colons = s.bytes().filter(|&b| b == b':').count();
    if colons > 0 {
        if colons > 2 {
            return None;
        }
        let mut total = 0.0f64;
        let mut parts = 0usize;
        let mut rest = s;
        loop {
            let (v, consumed) = parse_decimal_prefix(rest)?;
            if v < 0.0 || !v.is_finite() {
                return None;
            }
            total = total * 60.0 + v;
            parts += 1;
            rest = &rest[consumed..];
            if let Some(after) = rest.strip_prefix(':') {
                rest = after;
            } else {
                break;
            }
        }
        if parts != colons + 1 || !rest.trim().is_empty() {
            return None;
        }
        return Some((total * 1000.0 + 0.5) as i64);
    }
    let (v, consumed) = parse_decimal_prefix(s)?;
    if v < 0.0 || !v.is_finite() {
        return None;
    }
    match s[consumed..].trim() {
        "" | "s" => Some((v * 1000.0 + 0.5) as i64),
        "ms" => Some((v + 0.5) as i64),
        "min" => Some((v * 60_000.0 + 0.5) as i64),
        "h" => Some((v * 3_600_000.0 + 0.5) as i64),
        _ => None,
    }
}

fn node_first_text<'a>(doc: &'a Document, node: &exreader_core::document::DocNode) -> &'a str {
    let mut c = node.first_child;
    while let Some(ci) = c {
        if doc.nodes[ci].kind == NodeKind::Text
            && let Some(t) = doc.nodes[ci].text.as_deref()
        {
            return t;
        }
        c = doc.nodes[ci].next_sibling;
    }
    ""
}

fn child_named(doc: &Document, parent: usize, wanted: &str) -> Option<usize> {
    let mut c = doc.nodes[parent].first_child;
    while let Some(ci) = c {
        if doc.nodes[ci].name.as_deref().map(local_name) == Some(wanted) {
            return Some(ci);
        }
        c = doc.nodes[ci].next_sibling;
    }
    None
}

fn walk_smil_eager(
    doc: &Document,
    smil: &Document,
    smil_path: &str,
    node_idx: usize,
    depth: usize,
    overlay: &mut MediaOverlay,
) -> Result<()> {
    if depth > 64 {
        return Err(Error::limit("SMIL nesting exceeds 64 levels"));
    }
    let mut child = smil.nodes[node_idx].first_child;
    while let Some(ci) = child {
        let node = &smil.nodes[ci];
        if node.kind != NodeKind::Text {
            if node.name.as_deref().map(local_name) == Some("par") {
                add_clip_eager(doc, smil, smil_path, ci, overlay);
            } else {
                walk_smil_eager(doc, smil, smil_path, ci, depth + 1, overlay)?;
            }
        }
        child = node.next_sibling;
    }
    Ok(())
}

fn add_clip_eager(
    doc: &Document,
    smil: &Document,
    smil_path: &str,
    par_idx: usize,
    overlay: &mut MediaOverlay,
) {
    let (Some(text_idx), Some(audio_idx)) = (
        child_named(smil, par_idx, "text"),
        child_named(smil, par_idx, "audio"),
    ) else {
        return;
    };
    let par = &smil.nodes[par_idx];
    let text_el = &smil.nodes[text_idx];
    let audio_el = &smil.nodes[audio_idx];
    let par_id = par.attribute("id").unwrap_or("").to_owned();
    let src = text_el.attribute("src").unwrap_or("");
    let fragment = src.split_once('#').map_or_else(String::new, |(_, frag)| {
        uri_decode(frag).unwrap_or_else(|| frag.to_owned())
    });
    let text_path = resolve_path(smil_path, src).unwrap_or_default();
    let audio_path = audio_el
        .attribute("src")
        .and_then(|s| resolve_path(smil_path, s))
        .unwrap_or_default();
    let clip_begin_ms = audio_el
        .attribute("clipBegin")
        .and_then(parse_smil_clock_ms)
        .unwrap_or(0);
    let clip_end_ms = audio_el
        .attribute("clipEnd")
        .and_then(parse_smil_clock_ms)
        .unwrap_or(-1);
    let audio_present =
        !audio_path.is_empty() && doc.resources.iter().any(|r| r.path == audio_path);
    if !audio_present {
        overlay.missing_audio += 1;
    }
    let text_part = (!text_path.is_empty())
        .then(|| doc.chapters.iter().position(|c| c.path == text_path))
        .flatten();
    let (text_start, text_end) = match text_part {
        Some(ch_idx) if fragment.is_empty() => {
            let root = &doc.nodes[doc.chapters[ch_idx].root];
            (root.start, root.end)
        }
        Some(ch_idx) => doc
            .nodes
            .iter()
            .find(|n| {
                n.chapter == Some(ch_idx)
                    && n.kind != NodeKind::Text
                    && n.attribute("id") == Some(fragment.as_str())
            })
            .map_or((None, None), |n| (n.start, n.end)),
        None => (None, None),
    };
    if text_start.is_none() {
        overlay.unresolved_text += 1;
    }
    overlay.clips.push(OverlayClip {
        par_id,
        text_path,
        fragment,
        text_part,
        text_start,
        text_end,
        audio_path,
        clip_begin_ms,
        clip_end_ms,
        audio_present,
    });
}

#[allow(clippy::too_many_arguments)]
fn walk_smil_lazy(
    index: &Document,
    smil: &Document,
    smil_path: &str,
    node_idx: usize,
    depth: usize,
    overlay: &mut MediaOverlay,
    cache: &mut HashMap<usize, Option<Document>>,
    load_part: &mut impl FnMut(usize, Option<&Control<'_>>) -> Result<Document>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if depth > 64 {
        return Err(Error::limit("SMIL nesting exceeds 64 levels"));
    }
    check_cancelled(control)?;
    let mut child = smil.nodes[node_idx].first_child;
    while let Some(ci) = child {
        let node = &smil.nodes[ci];
        if node.kind != NodeKind::Text {
            if node.name.as_deref().map(local_name) == Some("par") {
                add_clip_lazy(
                    index, smil, smil_path, ci, overlay, cache, load_part, control,
                )?;
            } else {
                walk_smil_lazy(
                    index,
                    smil,
                    smil_path,
                    ci,
                    depth + 1,
                    overlay,
                    cache,
                    load_part,
                    control,
                )?;
            }
        }
        child = node.next_sibling;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn add_clip_lazy(
    index: &Document,
    smil: &Document,
    smil_path: &str,
    par_idx: usize,
    overlay: &mut MediaOverlay,
    cache: &mut HashMap<usize, Option<Document>>,
    load_part: &mut impl FnMut(usize, Option<&Control<'_>>) -> Result<Document>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let (Some(text_idx), Some(audio_idx)) = (
        child_named(smil, par_idx, "text"),
        child_named(smil, par_idx, "audio"),
    ) else {
        return Ok(());
    };
    let par = &smil.nodes[par_idx];
    let text_el = &smil.nodes[text_idx];
    let audio_el = &smil.nodes[audio_idx];
    let par_id = par.attribute("id").unwrap_or("").to_owned();
    let src = text_el.attribute("src").unwrap_or("");
    let fragment = src.split_once('#').map_or_else(String::new, |(_, frag)| {
        uri_decode(frag).unwrap_or_else(|| frag.to_owned())
    });
    let text_path = resolve_path(smil_path, src).unwrap_or_default();
    let audio_path = audio_el
        .attribute("src")
        .and_then(|s| resolve_path(smil_path, s))
        .unwrap_or_default();
    let clip_begin_ms = audio_el
        .attribute("clipBegin")
        .and_then(parse_smil_clock_ms)
        .unwrap_or(0);
    let clip_end_ms = audio_el
        .attribute("clipEnd")
        .and_then(parse_smil_clock_ms)
        .unwrap_or(-1);
    let audio_present =
        !audio_path.is_empty() && index.resources.iter().any(|r| r.path == audio_path);
    if !audio_present {
        overlay.missing_audio += 1;
    }
    let text_part = (!text_path.is_empty())
        .then(|| index.chapters.iter().position(|c| c.path == text_path))
        .flatten();
    let (text_start, text_end) = if let Some(ch_idx) = text_part {
        check_cancelled(control)?;
        if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(ch_idx) {
            let loaded = load_part(ch_idx, control)?;
            slot.insert(Some(loaded));
        }
        match cache.get(&ch_idx).and_then(Option::as_ref) {
            Some(doc) if fragment.is_empty() => {
                let len = doc.text().len();
                (Some(0), Some(len))
            }
            Some(doc) => doc
                .nodes()
                .iter()
                .find(|n| n.kind != NodeKind::Text && n.attribute("id") == Some(fragment.as_str()))
                .and_then(|n| n.start.map(|s| (Some(s), n.end)))
                .unwrap_or((None, None)),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    if text_start.is_none() {
        overlay.unresolved_text += 1;
    }
    overlay.clips.push(OverlayClip {
        par_id,
        text_path,
        fragment,
        text_part,
        text_start,
        text_end,
        audio_path,
        clip_begin_ms,
        clip_end_ms,
        audio_present,
    });
    Ok(())
}
