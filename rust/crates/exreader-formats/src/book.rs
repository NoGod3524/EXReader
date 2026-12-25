// SPDX-License-Identifier: MIT
//! Publication-only section boundaries and fallback heading navigation.
//! Eager document import keeps the original single FB2 tree for export.

use crate::mobi::add_book_chapter;
use exreader_core::document::{DocNavigation, Document, MAX_CHAPTERS, NodeKind, local_name};
use exreader_core::error::{Error, Format, Limits, Result};
use std::collections::HashMap;

/// Prepare a classic MOBI or FB2 document for per-part publication access.
pub fn prepare(mut doc: Document) -> Result<Document> {
    if doc.format == Format::Fb2 {
        doc = split_fb2(doc)?;
    }
    if matches!(doc.format, Format::Mobi | Format::Fb2) && doc.try_navigation()?.is_empty() {
        heading_navigation(&mut doc)?;
    }
    Ok(doc)
}

fn heading_navigation(doc: &mut Document) -> Result<()> {
    let mut parents: Vec<(usize, usize)> = Vec::new();
    let mut budget = Limits::MAX_TEXT;
    for (i, node) in doc.nodes.iter_mut().enumerate() {
        let level = if doc.format == Format::Fb2 {
            let Some(level) = node
                .attribute("data-fb2-title")
                .and_then(|s| s.parse().ok())
            else {
                continue;
            };
            level
        } else if node.kind == NodeKind::Heading {
            0
        } else {
            continue;
        };
        let (Some(part), Some(start), Some(end)) = (node.chapter, node.start, node.end) else {
            continue;
        };
        if start >= end {
            continue;
        }
        if doc.navigation.len() >= MAX_CHAPTERS {
            return Err(Error::limit("Book navigation exceeds 10000 entries"));
        }
        if node.attribute("id").is_none() {
            node.set_attribute("id", format!("book-heading-{i}"))?;
        }
        let id = node.attribute("id").unwrap_or_default();
        let href = format!("{}#{id}", doc.chapters[part].path);
        budget = budget
            .checked_sub(end - start + href.len())
            .ok_or_else(|| Error::limit("Book navigation byte budget exceeded"))?;
        while parents.last().is_some_and(|&(l, _)| l >= level) {
            parents.pop();
        }
        let parent = parents.last().map(|&(_, n)| n);
        if parents.len() >= 256 {
            return Err(Error::limit("FB2 navigation nesting exceeds limit"));
        }
        parents.push((level, doc.navigation.len()));
        doc.navigation.push(DocNavigation {
            parent,
            part: Some(part),
            label: doc.text[start..end].to_owned(),
            href,
            base: String::new(),
            role: "toc".to_owned(),
            play_order: None,
        });
    }
    Ok(())
}

struct Split<'a> {
    source: &'a Document,
    out: Document,
    budget: usize,
}

impl Split<'_> {
    fn copy(&mut self, root: usize, parent: usize, wrapper: bool) -> Result<usize> {
        let part = self.out.chapters.len() - 1;
        let first = self.out.nodes.len();
        let mut todo = vec![(root, parent)];
        while let Some((at, parent)) = todo.pop() {
            let node = &self.source.nodes[at];
            let bytes = node.text.as_ref().map_or(0, String::len)
                + node.name.as_ref().map_or(0, String::len)
                + node
                    .attributes
                    .iter()
                    .map(|a| a.name.len() + a.value.len())
                    .sum::<usize>();
            self.budget = self
                .budget
                .checked_sub(bytes)
                .ok_or_else(|| Error::limit("FB2 section model byte limit"))?;
            let copy = self.out.push_node(
                Some(parent),
                Some(part),
                node.kind,
                node.name.clone(),
                node.text.clone(),
            )?;
            self.out.nodes[copy].attributes.clone_from(&node.attributes);
            if wrapper {
                break;
            }
            if at != root
                && let Some(next) = node.next_sibling
            {
                todo.push((next, parent));
            }
            if let Some(child) = node.first_child {
                todo.push((child, copy));
            }
        }
        Ok(first)
    }
}

fn split_fb2(mut doc: Document) -> Result<Document> {
    let element = |tag: &str| {
        doc.nodes
            .iter()
            .position(|n| n.name.as_deref().map(local_name) == Some(tag))
    };
    let body = element("body").ok_or_else(|| Error::format("FB2 has no body"))?;
    let head = element("head");
    // Mark ancestors once. A section containing nested sections can resume
    // after a child and produce a second part in document order.
    let mut marked = vec![false; doc.nodes.len()];
    for (i, node) in doc.nodes.iter().enumerate().rev() {
        if node.attribute("data-fb2-section").is_some() {
            marked[i] = true;
        }
        if marked[i]
            && let Some(parent) = node.parent
        {
            marked[parent] = true;
        }
    }
    let mut out = Document::new_empty(Format::Fb2);
    out.resources = std::mem::take(&mut doc.resources);
    out.title = std::mem::take(&mut doc.title);
    out.metadata = std::mem::take(&mut doc.metadata);
    out.language = doc.language.take();
    if let Some(cover) = out.resources.iter().find(|r| r.properties == "cover-image")
        && !doc
            .nodes
            .iter()
            .any(|n| n.attribute("src") == Some(&cover.path))
    {
        let path = cover.path.clone();
        let container = add_book_chapter(&mut out)?;
        let image = out.push_node(
            Some(container),
            Some(0),
            NodeKind::Image,
            Some("img".into()),
            None,
        )?;
        out.nodes[image].set_attribute("src", path)?;
    }
    let mut split = Split {
        out,
        source: &doc,
        budget: Limits::MAX_INPUT as usize,
    };
    let mut active = None;
    let mut container = 0;
    let mut todo = vec![(body, None)];
    while let Some((at, owner)) = todo.pop() {
        let node = &doc.nodes[at];
        if at != body
            && let Some(next) = node.next_sibling
        {
            todo.push((next, owner));
        }
        if marked[at] {
            let owner = if node.attribute("data-fb2-section").is_some() {
                Some(at)
            } else {
                owner
            };
            if let Some(child) = node.first_child {
                todo.push((child, owner));
            }
            continue;
        }
        if node.kind == NodeKind::Text
            && node
                .text
                .as_deref()
                .is_none_or(|s| s.trim_ascii().is_empty())
        {
            continue;
        }
        if active != Some(owner) {
            container = add_book_chapter(&mut split.out)?;
            if let Some(head) = head
                && let Some(html) = split.out.nodes[container].parent
            {
                split.copy(head, html, false)?;
            }
            if let Some(section) = owner {
                container = split.copy(section, container, true)?;
            }
            active = Some(owner);
        }
        split.copy(at, container, false)?;
    }
    let mut out = split.out;
    if out.chapters.is_empty() {
        return Err(Error::format("FB2_EMPTY: no readable sections"));
    }
    // A resumed section can repeat its ID. Links refer to its first occurrence.
    let mut targets = HashMap::new();
    for node in &out.nodes {
        if let (Some(id), Some(part)) = (node.attribute("id"), node.chapter) {
            targets.entry(id.to_owned()).or_insert(part);
        }
    }
    for node in &mut out.nodes {
        if let Some(href) = node.attribute("href")
            && let Some(part) = href.strip_prefix('#').and_then(|id| targets.get(id))
        {
            node.set_attribute("href", format!("{}{href}", out.chapters[*part].path))?;
        }
    }
    out.finish_projection()?;
    Ok(out)
}
