// SPDX-License-Identifier: MIT
//! Streaming outline profile used by the private Python library. Its limits
//! and destination namespaces differ from the public tagged-navigation API.

use super::{build_page_index, decode_pdf_text_string};
use crate::PdfDocument;
use exreader_core::error::{Error, Result, Status};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, ObjectIdentifier};
use hayro_syntax::xref::XRef;
use std::collections::{HashMap, HashSet};

const ITEMS: usize = 10_000;
const LEVELS: usize = 64;
const TITLE_BYTES: usize = 8 * 1024 * 1024;
const NAME_WORK: usize = 1_048_576;

fn invalid() -> Error {
    Error::format("Invalid or cyclic PDF bookmark tree")
}
fn work_limit() -> Error {
    Error::limit("PDF destination tree work limit exceeded")
}

// The generic object accessor suppresses references back to ancestors.
// Resolve raw references here so visited-node and tree-depth checks see them.
fn resolve<'a>(xref: &'a XRef, value: MaybeRef<Object<'a>>) -> Option<Object<'a>> {
    match value {
        MaybeRef::Ref(reference) => xref.get::<Object<'a>>(reference.into()),
        MaybeRef::NotRef(value) => Some(value),
    }
}

fn named<'a>(
    xref: &'a XRef,
    tree: &Dict<'a>,
    key: &[u8],
    depth: usize,
    remaining: &mut usize,
) -> Result<Option<Object<'a>>> {
    if depth >= 32 {
        return Err(work_limit());
    }
    *remaining = remaining.checked_sub(1).ok_or_else(work_limit)?;
    if let Some(names) = tree.get::<Array<'a>>(b"Names") {
        let mut entries = names.iter::<Object<'a>>();
        while let Some(name) = entries.next() {
            *remaining = remaining.checked_sub(1).ok_or_else(work_limit)?;
            let value = entries.next();
            let matches = match name {
                Object::String(s) => s.as_bytes() == key,
                Object::Name(n) => n.as_ref() == key,
                _ => false,
            };
            if matches {
                return Ok(value);
            }
        }
    }
    if let Some(kids) = tree.get::<Array<'a>>(b"Kids") {
        for child in kids
            .raw_iter()
            .filter_map(|v| resolve(xref, v)?.into_dict())
        {
            if let Some(value) = named(xref, &child, key, depth + 1, remaining)? {
                return Ok(Some(value));
            }
        }
    }
    Ok(None)
}

fn destination<'a>(
    xref: &'a XRef,
    item: &Dict<'a>,
    catalog: &Dict<'a>,
    index: &HashMap<ObjectIdentifier, usize>,
    remaining: &mut usize,
) -> Result<Option<usize>> {
    let target = item.get::<Object<'a>>(b"Dest").or_else(|| {
        let action = item.get::<Dict<'a>>(b"A")?;
        if action.get::<Name<'a>>(b"S")?.as_ref() != b"GoTo" {
            return None;
        }
        action.get::<Object<'a>>(b"D")
    });
    let target = match target {
        Some(Object::Name(name)) if name.as_ref().len() <= 4096 && !name.as_ref().contains(&0) => {
            catalog
                .get::<Dict<'a>>(b"Dests")
                .and_then(|d| d.get::<Object<'a>>(name.as_ref()))
        }
        Some(Object::String(s)) if s.as_bytes().len() <= 4096 => {
            let Some(tree) = catalog
                .get::<Dict<'a>>(b"Names")
                .and_then(|d| d.get::<Dict<'a>>(b"Dests"))
            else {
                return Ok(None);
            };
            named(xref, &tree, s.as_bytes(), 0, remaining)?
        }
        other => other,
    };
    let array = match target {
        Some(Object::Dict(dict)) => dict.get::<Array<'a>>(b"D"),
        Some(Object::Array(a)) => Some(a),
        _ => None,
    };
    let page = array.and_then(|a| match a.raw_iter().next()? {
        MaybeRef::Ref(r) => index.get(&ObjectIdentifier::from(r)).copied(),
        MaybeRef::NotRef(_) => None,
    });
    Ok(page)
}

impl PdfDocument {
    /// Visit titled bookmarks in depth-first order with one-based levels and
    /// optional zero-based pages. A false return stops before the next node.
    pub fn visit_bookmarks(
        &self,
        sink: impl FnMut(&str, usize, Option<usize>) -> bool,
    ) -> Result<()> {
        self.visit_indexed_bookmarks(&build_page_index(self.pdf.pages()), sink)
    }

    pub(crate) fn visit_indexed_bookmarks(
        &self,
        index: &HashMap<ObjectIdentifier, usize>,
        mut sink: impl FnMut(&str, usize, Option<usize>) -> bool,
    ) -> Result<()> {
        let xref = self.pdf.xref();
        let Some(catalog) = xref.get::<Dict<'_>>(xref.root_id()) else {
            return Ok(());
        };
        let Some(first) = catalog
            .get::<Dict<'_>>(b"Outlines")
            .and_then(|d| d.get::<Object<'_>>(b"First"))
        else {
            return Ok(());
        };
        let mut stack = vec![(first, 1usize)];
        let mut seen = HashSet::new();
        let mut budget = TITLE_BYTES;
        let mut remaining = NAME_WORK;
        while let Some((node, level)) = stack.pop() {
            if matches!(node, Object::Null(_)) {
                continue;
            }
            if level > LEVELS || seen.len() >= ITEMS {
                return Err(Error::limit("PDF bookmark tree limit exceeded"));
            }
            let dict = node.into_dict().ok_or_else(invalid)?;
            if !seen.insert(std::ptr::from_ref(dict.data())) {
                return Err(invalid());
            }
            match dict
                .get_raw::<Object<'_>>(b"Title")
                .and_then(|v| resolve(xref, v))
            {
                None | Some(Object::Null(_)) => {}
                Some(Object::String(s)) => {
                    let title = decode_pdf_text_string(s.as_bytes())?;
                    budget = budget
                        .checked_sub(title.len())
                        .ok_or_else(|| Error::limit("PDF bookmark titles exceed 8 MiB"))?;
                    let page = destination(xref, &dict, &catalog, index, &mut remaining)?;
                    if !sink(&title, level, page) {
                        return Err(Error::new(
                            Status::Cancelled,
                            "PDF bookmark collection stopped",
                        ));
                    }
                }
                _ => return Err(Error::format("PDF metadata value is not a text string")),
            }
            if let Some(next) = dict
                .get_raw::<Object<'_>>(b"Next")
                .and_then(|v| resolve(xref, v))
            {
                stack.push((next, level));
            }
            if let Some(child) = dict
                .get_raw::<Object<'_>>(b"First")
                .and_then(|v| resolve(xref, v))
            {
                stack.push((child, level + 1));
            }
        }
        Ok(())
    }
}
