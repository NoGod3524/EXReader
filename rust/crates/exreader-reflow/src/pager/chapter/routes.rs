// SPDX-License-Identifier: MIT

//! Chapter-local CFI routes use global XML ordinals. Only the target text,
//! its assertion context and ancestors need a local document.

use super::{ChapterReader, Reset};
use exreader_core::cfi::{Cfi, CfiPoint};
use exreader_core::document::{NodeKind, XML_NS};
use exreader_core::error::{Control, Error, Result, check_cancelled};
use exreader_formats::chapter::ChapterWindow;
use std::fmt::Write as _;

/// Find a delimiter outside escaped XML ID and text assertions.
fn delimiter(text: &str, needle: char) -> Option<usize> {
    let mut asserted = false;
    let mut escape = false;
    for (i, ch) in text.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        match ch {
            '^' => escape = true,
            '[' => asserted = true,
            ']' => asserted = false,
            c if c == needle && !asserted => return Some(i),
            _ => {}
        }
    }
    None
}

pub(super) fn body_path(path: &str) -> &str {
    &path[..delimiter(path, ':').unwrap_or(path.len())]
}

fn step(rest: &str) -> Result<(usize, &str, &str)> {
    let raw = rest
        .strip_prefix('/')
        .ok_or_else(|| Error::format("Invalid chapter CFI step"))?;
    let last = delimiter(raw, '/').unwrap_or(raw.len());
    let end = raw[..last]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(last);
    let index = raw[..end]
        .parse::<usize>()
        .map_err(|_| Error::format("Invalid chapter CFI ordinal"))?;
    Ok((index, &raw[end..last], &raw[last..]))
}

impl ChapterReader {
    fn route_window(
        &self,
        target: usize,
        quoted: bool,
        control: Option<&Control<'_>>,
    ) -> Result<ChapterWindow> {
        if self.querying.replace(true) {
            return Err(Error::argument("Reentrant chapter query"));
        }
        let _reset = Reset(&self.querying);
        let mut texts = Vec::new();
        let mut loaded = 0;
        let (mut first, mut last) = (target, target + 1);
        let available = self
            .budget
            .checked_sub(self.continuation.get())
            .ok_or_else(|| Error::limit("CFI continuation exceeds workspace"))?;
        for direction in [-1isize, 1] {
            let mut at = target;
            let mut scalars = 0;
            let mut space = false;
            loop {
                check_cancelled(control)?;
                if (direction < 0 || at != target) && self.index.kind(at) == Some(NodeKind::Text) {
                    let (a, b) = self.index.source_range(at).unwrap();
                    let span = b - a;
                    if 3 * (span + loaded) > available {
                        return Err(Error::limit("CFI text exceeds workspace"));
                    }
                    let remaining = available - 3 * loaded;
                    self.reader.borrow_mut().set_workspace(remaining)?;
                    let next = self.text(at, false, control);
                    self.reader.borrow_mut().set_workspace(available)?;
                    let text = next?;
                    if at != target {
                        for ch in text.chars() {
                            if !ch.is_ascii_whitespace() || !space {
                                scalars += 1;
                            }
                            space = ch.is_ascii_whitespace();
                        }
                    }
                    loaded += text.capacity();
                    texts.push((at, text));
                    first = first.min(at);
                    last = last.max(at + 1);
                }
                if !quoted || scalars >= 33 {
                    break;
                }
                let Some(next) = at
                    .checked_add_signed(direction)
                    .filter(|&n| n < self.index.node_count())
                else {
                    break;
                };
                at = next;
            }
        }
        // Include the normalized assertion scratch and both the source map
        // and the string allocations retained while the view is constructed.
        let live = 3 * loaded
            + texts.capacity() * size_of::<(usize, String)>()
            + self.reader.borrow().stats().retained;
        let budget = available
            .checked_sub(live)
            .ok_or_else(|| Error::limit("CFI context exceeds workspace"))?;
        let mut view = self
            .index
            .style_window(&self.metadata, first, last, budget, control)?;
        for (global, text) in texts {
            let local = view
                .global_nodes
                .binary_search(&global)
                .expect("selected CFI node");
            view.document.nodes[local].text = Some(text);
        }
        let mut stats = self.stats.get();
        let observed = stats.index_bytes
            + stats.parse_workspace_bytes
            + self.continuation.get()
            + live
            + view.peak_bytes;
        stats.peak_parse_workspace_bytes = stats.peak_parse_workspace_bytes.max(observed);
        self.stats.set(stats);
        Ok(view)
    }

    fn ordinal(&self, target: usize) -> Result<usize> {
        let parent = self
            .index
            .parent(target)
            .ok_or_else(|| Error::format("Missing CFI parent"))?;
        let mut child = self.index.first_child(parent);
        let mut ordinal = 0;
        while let Some(node) = child {
            let text = self.index.kind(node) == Some(NodeKind::Text);
            if !text {
                ordinal += 2;
            }
            if node == target {
                return Ok(ordinal + usize::from(text));
            }
            child = self.index.next_sibling(node);
        }
        Err(Error::format("Missing CFI node"))
    }

    pub(super) fn text_cfi(
        &self,
        point: CfiPoint,
        context: usize,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        let view = self.route_window(point.node, context > 0, control)?;
        let local = view
            .global_nodes
            .binary_search(&point.node)
            .expect("selected CFI node");
        let local_point = CfiPoint {
            node: local,
            ..point
        };
        let path = if context == 0 {
            view.document.cfi_path_create(0, local_point, control)?
        } else {
            view.document
                .cfi_path_create_quoted(0, local_point, context, control)?
        };
        let root = self
            .index
            .first_child(1)
            .ok_or_else(|| Error::format("Empty chapter"))?;
        let mut chain = Vec::new();
        let mut at = point.node;
        while at != root {
            chain.push(self.ordinal(at)?);
            at = self
                .index
                .parent(at)
                .ok_or_else(|| Error::format("Invalid CFI ancestor"))?;
        }
        let mut out = self.epub.cfi_prefix(self.part, control)?;
        let mut rest = body_path(&path);
        for number in chain.into_iter().rev() {
            let (_, assertion, next) = step(rest)?;
            let _ = write!(out, "/{number}{assertion}");
            rest = next;
        }
        out.push_str(&path[body_path(&path).len()..]);
        out.push(')');
        Cfi::parse(&out).map_err(|(_, err)| err)?;
        Ok(out)
    }

    pub(super) fn resolve_text_cfi(
        &self,
        path: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<CfiPoint>> {
        let mut rest = body_path(path);
        if rest.len() == path.len() {
            return Ok(None);
        }
        Cfi::parse(path).map_err(|(_, err)| err)?;
        let suffix = &path[rest.len()..];
        let mut node = self
            .index
            .first_child(1)
            .ok_or_else(|| Error::format("Empty chapter"))?;
        while !rest.is_empty() {
            check_cancelled(control)?;
            let (expected, assertion, next) = step(rest)?;
            let mut ordinal = 0;
            let mut child = self.index.first_child(node);
            let mut selected = None;
            while let Some(at) = child {
                let text = self.index.kind(at) == Some(NodeKind::Text);
                if !text {
                    ordinal += 2;
                }
                if ordinal + usize::from(text) == expected {
                    selected = Some(at);
                    break;
                }
                child = self.index.next_sibling(at);
            }
            // Let the general resolver handle unusual boundaries or a moved
            // item requiring ID-based correction.
            let Some(at) = selected else {
                return Ok(None);
            };
            if !assertion.is_empty() {
                let Some(raw) = assertion
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                else {
                    return Ok(None);
                };
                let mut id = String::new();
                let mut escaped = false;
                for ch in raw.chars() {
                    if !escaped && ch == '^' {
                        escaped = true;
                        continue;
                    }
                    if !escaped && ch == ';' {
                        return Ok(None);
                    }
                    id.push(ch);
                    escaped = false;
                }
                let actual = self
                    .index
                    .attribute(at, "id")
                    .or_else(|| self.index.attribute(at, &format!("{XML_NS}id")));
                if actual != Some(id.as_str()) {
                    return Ok(None);
                }
            }
            node = at;
            rest = next;
        }
        if self.index.kind(node) != Some(NodeKind::Text) {
            return Ok(None);
        }
        let view = self.route_window(node, suffix.contains('['), control)?;
        let local = view
            .global_nodes
            .binary_search(&node)
            .expect("selected CFI node");
        let bare = view.document.cfi_path_create(
            0,
            CfiPoint {
                node: local,
                offset: Some(0),
                side: 0,
            },
            control,
        )?;
        let local_path = format!("{}{suffix}", body_path(&bare));
        let mut point = view.document.cfi_path_resolve(0, &local_path, control)?;
        point.node = view.global_nodes[point.node];
        Ok(Some(point))
    }
}
