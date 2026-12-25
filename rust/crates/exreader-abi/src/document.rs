// SPDX-License-Identifier: MIT
use crate::{raw::*, support::*};
use exreader_core::{
    document::*,
    error::{Error, Limits, Result},
};
use std::{cell::OnceCell, ffi::c_char, ptr::null, sync::Arc};

struct View<T> {
    items: Vec<T>,
    _arena: Arena,
}
impl<T> View<T> {
    fn new(build: impl FnOnce(&mut Arena) -> Vec<T>) -> Self {
        let mut arena = Arena::default();
        let items = build(&mut arena);
        Self {
            items,
            _arena: arena,
        }
    }
}

/// Immutable after publication. Construct each C view only when first queried.
pub(crate) struct Doc {
    pub(crate) doc: Arc<Document>,
    pub(crate) source_pub: Option<(u64, usize)>,
    title: *const c_char,
    _strings: Arena,
    text: OnceCell<Vec<u8>>,
    nodes: OnceCell<View<exr_node>>,
    chapters: OnceCell<View<exr_chapter>>,
    blocks: OnceCell<View<exr_block>>,
    resources: OnceCell<View<exr_resource>>,
    media: OnceCell<View<exr_media_item>>,
}
impl Doc {
    /// The C text-block reader has no author stylesheet. Use its defaults
    /// when the complete body is representable by headings and paragraphs.
    /// Keep the DOM, user CSS, and structured documents (e.g. tables with
    /// cell styles) intact for layout and round-trip export.
    pub(crate) fn configure_flow(&self, config: &mut exreader_reflow::LayoutConfig) {
        let format = self.doc.format();
        if format != exreader_core::error::Format::Html
            || self.source_pub.is_some()
            || !config.document_css
        {
            return;
        }
        let plain_blocks = self.doc.nodes().iter().all(|node| {
            if node.attribute("style").is_some() {
                return false;
            }
            match node.kind {
                NodeKind::Document
                | NodeKind::Chapter
                | NodeKind::Text
                | NodeKind::Paragraph
                | NodeKind::Heading => true,
                NodeKind::Element | NodeKind::Section => matches!(
                    node.html_tag(format),
                    "html" | "head" | "title" | "style" | "meta" | "body"
                ),
                _ => false,
            }
        });
        if plain_blocks {
            config.document_css = false;
        }
    }
}
impl Handle for exr_document {
    type Data = Doc;
}
pub(crate) fn give_document(doc: Document) -> *mut exr_document {
    give_shared(Arc::new(doc))
}
pub(crate) fn give_shared(doc: Arc<Document>) -> *mut exr_document {
    give_doc_with_origin(doc, None)
}
pub(crate) fn give_pub_part(doc: Arc<Document>, pub_id: u64, part: usize) -> *mut exr_document {
    give_doc_with_origin(doc, Some((pub_id, part)))
}
fn give_doc_with_origin(doc: Arc<Document>, source_pub: Option<(u64, usize)>) -> *mut exr_document {
    let mut a = Arena::default();
    let title = a.string(doc.title());
    give::<exr_document>(Doc {
        doc,
        source_pub,
        title,
        _strings: a,
        text: OnceCell::new(),
        nodes: OnceCell::new(),
        chapters: OnceCell::new(),
        blocks: OnceCell::new(),
        resources: OnceCell::new(),
        media: OnceCell::new(),
    })
}
pub(crate) fn resource_view(a: &mut Arena, n: &Resource) -> exr_resource {
    exr_resource {
        id: a.string(&n.id),
        path: a.string(&n.path),
        media_type: a.string(&n.media_type),
        properties: a.string(&n.properties),
    }
}
fn node_kind(k: exr_node_kind) -> Result<NodeKind> {
    Ok(match k {
        EXR_NODE_DOCUMENT => NodeKind::Document,
        EXR_NODE_CHAPTER => NodeKind::Chapter,
        EXR_NODE_ELEMENT => NodeKind::Element,
        EXR_NODE_TEXT => NodeKind::Text,
        EXR_NODE_SECTION => NodeKind::Section,
        EXR_NODE_PARAGRAPH => NodeKind::Paragraph,
        EXR_NODE_HEADING => NodeKind::Heading,
        EXR_NODE_LIST => NodeKind::List,
        EXR_NODE_LIST_ITEM => NodeKind::ListItem,
        EXR_NODE_LINK => NodeKind::Link,
        EXR_NODE_IMAGE => NodeKind::Image,
        EXR_NODE_TABLE => NodeKind::Table,
        EXR_NODE_ROW => NodeKind::Row,
        EXR_NODE_CELL => NodeKind::Cell,
        EXR_NODE_BREAK => NodeKind::Break,
        EXR_NODE_NOTE => NodeKind::Note,
        _ => return Err(Error::argument("Invalid node kind")),
    })
}

unsafe fn construct(p: &exr_document_input) -> Result<Document> {
    let mut budget = Limits::MAX_TEXT;
    let mut copy = |s: *const c_char| -> Result<Option<String>> {
        // SAFETY: non-null strings are live for document construction.
        let value = unsafe { optional(s)? };
        if let Some(s) = value {
            budget = budget
                .checked_sub(s.len() + 1)
                .ok_or_else(|| Error::limit("Construction strings exceed limit"))?;
        }
        Ok(value.map(str::to_owned))
    };
    let title = copy(p.title)?.unwrap_or_default();
    let mut nodes = Vec::new();
    let mut chapters = Vec::new();
    let mut resources = Vec::new();
    let mut remaining = Limits::MAX_INPUT as usize;
    // SAFETY: arrays, attributes, and blobs are host-owned and live for this call.
    unsafe {
        for n in slice(p.nodes, p.node_count, Limits::MAX_NODES)? {
            let mut attributes = Vec::new();
            for v in slice(n.attributes, n.attribute_count, MAX_NODE_ATTRIBUTES)? {
                attributes.push(Attribute {
                    name: copy(v.name)?.ok_or_else(|| Error::argument("Missing attribute name"))?,
                    value: copy(v.value)?
                        .ok_or_else(|| Error::argument("Missing attribute value"))?,
                });
            }
            nodes.push(NodeInput {
                kind: node_kind(n.kind)?,
                parent: (n.parent != usize::MAX).then_some(n.parent),
                name: copy(n.name)?,
                text: copy(n.text)?,
                attributes,
            });
        }
        for c in slice(p.chapters, p.chapter_count, MAX_CHAPTERS)? {
            chapters.push(ChapterInput {
                id: copy(c.id)?.unwrap_or_default(),
                path: copy(c.path)?.unwrap_or_default(),
                root: c.root,
                in_reading_order: c.in_reading_order != 0,
            });
        }
        for r in slice(p.resources, p.resource_count, MAX_RESOURCES)? {
            let data = if r.data.is_null() && r.size == 0 {
                None
            } else {
                let b = slice(
                    r.data.cast::<u8>(),
                    r.size,
                    remaining.min(MAX_RESOURCE_BYTES),
                )?;
                remaining -= b.len();
                Some(b.to_vec())
            };
            resources.push(ResourceInput {
                id: copy(r.info.id)?.unwrap_or_default(),
                path: copy(r.info.path)?.unwrap_or_default(),
                media_type: copy(r.info.media_type)?.unwrap_or_default(),
                properties: copy(r.info.properties)?.unwrap_or_default(),
                data,
            });
        }
    }
    Document::create(&DocumentInput {
        title,
        nodes,
        chapters,
        resources,
    })
}

const _: crate::contracts::exr_document_create = exr_document_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_create(
    input: *const exr_document_input,
    out: *mut *mut exr_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = give_document(construct(crate::support::input(input)?)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_free = exr_document_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_free(doc: *mut exr_document) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(doc));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_format = exr_document_format;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_format(doc: *const exr_document) -> exr_format {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(EXR_CUSTOM, || Ok(get(doc)?.doc.format() as exr_format)) }
}

const _: crate::contracts::exr_document_page_progression = exr_document_page_progression;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_page_progression(doc: *const exr_document) -> exr_direction {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(EXR_DIRECTION_LTR, || {
            Ok(get(doc)?.doc.page_progression() as exr_direction)
        })
    }
}

const _: crate::contracts::exr_document_title = exr_document_title;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_title(doc: *const exr_document) -> *const c_char {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(null(), || Ok(get(doc)?.title)) }
}

const _: crate::contracts::exr_document_text = exr_document_text;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_text(
    doc: *const exr_document,
    size: *mut usize,
) -> *const c_char {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(size, 0);
            let d = get(doc)?;
            let b = d.text.get_or_init(|| {
                let mut v = Vec::with_capacity(d.doc.text().len() + 1);
                v.extend_from_slice(d.doc.text().as_bytes());
                v.push(0);
                v
            });
            set(size, b.len() - 1);
            Ok(b.as_ptr().cast())
        })
    }
}

// Count the flat SDK payload exactly once, independent of which views
// were requested. Rust-only workspaces use Document::memory_size.
pub(crate) fn document_payload(doc: &Document) -> usize {
    let string = |s: &str| s.len() + 1;
    let mut total = size_of::<Doc>();
    let mut charge = |n: usize| total = total.saturating_add(n);
    charge(string(doc.title()));
    charge(string(doc.text()));
    charge(doc.language().map_or(0, string));
    charge(doc.nodes.len().saturating_mul(size_of::<exr_node>()));
    charge(doc.nodes.node_payload_size(size_of::<exr_attribute>()));
    charge(doc.blocks.len().saturating_mul(size_of::<exr_block>()));
    for ch in doc.chapters() {
        charge(size_of::<exr_chapter>() + string(&ch.id) + string(&ch.path));
    }
    for r in doc.resources() {
        charge(
            size_of::<exr_resource>()
                + string(&r.id)
                + string(&r.path)
                + string(&r.media_type)
                + string(&r.properties),
        );
        if let Some(data) = &r.data {
            charge(size_of::<(*const u8, usize)>() + data.len().max(1));
        }
    }
    for m in doc.media() {
        charge(
            size_of::<exr_media_item>()
                + string(&m.tag)
                + string(&m.src)
                + m.path.as_deref().map_or(0, string)
                + string(&m.media_type)
                + m.poster.as_deref().map_or(0, string)
                + string(&m.label),
        );
    }
    total
}

const _: crate::contracts::exr_document_memory_size = exr_document_memory_size;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_memory_size(doc: *const exr_document) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(document_payload(&get(doc)?.doc))) }
}

const _: crate::contracts::exr_document_find = exr_document_find;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_find(
    doc: *const exr_document,
    query: *const c_char,
    from: usize,
    start: *mut usize,
    end: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let start = output(start)?;
            let end = output(end)?;
            *start = usize::MAX;
            *end = usize::MAX;
            (*start, *end) = get(doc)?
                .doc
                .find(string(query)?, from)?
                .unwrap_or((usize::MAX, usize::MAX));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_locate = exr_document_locate;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_locate(
    document: *const exr_document,
    fragment: *const c_char,
    location: *mut exr_location,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(location)?;
            let l = get(document)?.doc.locate(string(fragment)?)?;
            *out = exr_location {
                part: l.part.unwrap_or(usize::MAX),
                offset: l.offset.unwrap_or(usize::MAX),
                state: l.state as exr_link_state,
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_node_attribute = exr_node_attribute;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_node_attribute(
    node: *const exr_node,
    name: *const c_char,
) -> *const c_char {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            let n = input(node)?;
            let key = string(name)?;
            for a in slice(n.attributes, n.attribute_count, MAX_NODE_ATTRIBUTES)? {
                if string(a.name)? == key {
                    return Ok(a.value);
                }
            }
            Ok(null())
        })
    }
}

const _: crate::contracts::exr_document_nodes = exr_document_nodes;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_nodes(
    doc: *const exr_document,
    count: *mut usize,
) -> *const exr_node {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let d = get(doc)?;
            let v = d.nodes.get_or_init(|| {
                View::new(|a| {
                    d.doc
                        .nodes()
                        .iter()
                        .map(|n| {
                            let attributes = n
                                .attributes
                                .iter()
                                .map(|v| exr_attribute {
                                    name: a.string(&v.name),
                                    value: a.string(&v.value),
                                })
                                .collect();
                            exr_node {
                                kind: n.kind as exr_node_kind,
                                parent: n.parent.unwrap_or(usize::MAX),
                                first_child: n.first_child.unwrap_or(usize::MAX),
                                next_sibling: n.next_sibling.unwrap_or(usize::MAX),
                                chapter: n.chapter.unwrap_or(usize::MAX),
                                start: n.start.unwrap_or(usize::MAX),
                                end: n.end.unwrap_or(usize::MAX),
                                name: a.optional(n.name.as_deref()),
                                text: a.optional(n.text.as_deref()),
                                attributes: a.slice(attributes),
                                attribute_count: n.attributes.len(),
                            }
                        })
                        .collect()
                })
            });
            set(count, v.items.len());
            Ok(array_ptr(&v.items))
        })
    }
}

const _: crate::contracts::exr_document_chapters = exr_document_chapters;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_chapters(
    doc: *const exr_document,
    count: *mut usize,
) -> *const exr_chapter {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let d = get(doc)?;
            let v = d.chapters.get_or_init(|| {
                View::new(|a| {
                    d.doc
                        .chapters()
                        .iter()
                        .map(|n| exr_chapter {
                            id: a.string(&n.id),
                            path: a.string(&n.path),
                            root: n.root,
                            resource: n.resource.unwrap_or(usize::MAX),
                            in_spine: n.in_spine.into(),
                            linear: n.linear.into(),
                        })
                        .collect()
                })
            });
            set(count, v.items.len());
            Ok(array_ptr(&v.items))
        })
    }
}

const _: crate::contracts::exr_document_blocks = exr_document_blocks;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_blocks(
    doc: *const exr_document,
    count: *mut usize,
) -> *const exr_block {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let d = get(doc)?;
            let v = d.blocks.get_or_init(|| {
                View::new(|_| {
                    d.doc
                        .blocks()
                        .iter()
                        .map(|n| exr_block {
                            start: n.start,
                            end: n.end,
                            heading: n.heading.into(),
                        })
                        .collect()
                })
            });
            set(count, v.items.len());
            Ok(array_ptr(&v.items))
        })
    }
}

const _: crate::contracts::exr_document_resources = exr_document_resources;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_resources(
    doc: *const exr_document,
    count: *mut usize,
) -> *const exr_resource {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let d = get(doc)?;
            let v = d.resources.get_or_init(|| {
                View::new(|a| {
                    d.doc
                        .resources()
                        .iter()
                        .map(|n| resource_view(a, n))
                        .collect()
                })
            });
            set(count, v.items.len());
            Ok(array_ptr(&v.items))
        })
    }
}

const _: crate::contracts::exr_document_media = exr_document_media;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_media(
    doc: *const exr_document,
    count: *mut usize,
) -> *const exr_media_item {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let d = get(doc)?;
            let v = d.media.get_or_init(|| {
                View::new(|a| {
                    d.doc
                        .media()
                        .iter()
                        .map(|n| exr_media_item {
                            kind: n.kind as exr_media_kind,
                            state: n.state as exr_media_state,
                            flags: n.flags,
                            element: n.element,
                            placeholder: n.placeholder.unwrap_or(usize::MAX),
                            tag: a.string(&n.tag),
                            src: a.string(&n.src),
                            path: a.optional(n.path.as_deref()),
                            media_type: a.string(&n.media_type),
                            poster: a.optional(n.poster.as_deref()),
                            duration_ms: n.duration_ms,
                            source_count: n.source_count,
                            label: a.string(&n.label),
                        })
                        .collect()
                })
            });
            set(count, v.items.len());
            Ok(array_ptr(&v.items))
        })
    }
}
