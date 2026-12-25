// SPDX-License-Identifier: MIT
use crate::{
    document::give_document,
    raw::*,
    selectors::{anchor_input, anchor_match, anchor_view},
    support::*,
};
use exreader_core::{
    error::{Error, Limits, Result, check_cancelled},
    source::ByteSource,
    text::MetadataEntry,
};
use exreader_formats::{
    epub::{validate_epub, validate_epub_memory},
    epub_write::{EpubCover, epub_metadata_write},
    export::{export_document, export_epub, export_html_bundle},
    navigation::document_navigation,
    open, open_memory,
    sevenz::{SevenZArchive, SevenZOptions},
    txt::*,
    xmp::read_xmp,
};
use std::{
    ffi::{c_char, c_void},
    ptr::null,
    sync::Arc,
};

/// The published byte count excludes the spare terminator. Empty members and
/// empty text exports still get an owned buffer the host can release.
pub(crate) fn write_blob(out: &mut *mut c_void, n: &mut usize, mut data: Vec<u8>) {
    *n = data.len();
    data.reserve_exact(1);
    data.push(0);
    *out = owned_slice(data).cast();
}
pub(crate) fn metadata_view(a: &mut Arena, items: &[MetadataEntry]) -> *mut exr_metadata_entry {
    let v = items
        .iter()
        .map(|m| exr_metadata_entry {
            key: a.string(&m.key),
            value: a.string(&m.value),
        })
        .collect();
    a.slice(v)
}
pub(crate) fn owned_metadata(items: &[MetadataEntry]) -> *mut exr_metadata_entry {
    let mut a = Arena::default();
    let p = metadata_view(&mut a, items);
    a.publish(p)
}

/// A source is confined to a synchronous scan or a serialized SDK handle.
/// Neither TXT nor 7Z starts workers or exposes the underlying Arc to callers.
pub(crate) struct Source(exr_source);
// SAFETY: read_at and control targets remain valid on each host calling thread
// under the serialized source contract. This type never releases the context.
unsafe impl Send for Source {}
// SAFETY: all consumers of this private adapter serialize callbacks. In
// particular the Arc for a cursor only extends lifetime across host calls.
unsafe impl Sync for Source {}
impl ByteSource for Source {
    fn size(&self) -> u64 {
        self.0.size
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        let read = self
            .0
            .read_at
            .ok_or_else(|| Error::argument("Missing source reader"))?;
        let available = self
            .0
            .size
            .checked_sub(offset)
            .ok_or_else(|| Error::io("Invalid source offset"))?;
        let len = available.min(buffer.len() as u64) as usize;
        if len == 0 {
            return Ok(0);
        }
        // SAFETY: this writable range is exclusive for the synchronous callback.
        let n = unsafe { read(self.0.context, offset, buffer.as_mut_ptr().cast(), len) };
        if n == 0 || n > len {
            return Err(Error::io("Invalid source read length"));
        }
        Ok(n)
    }
}
pub(crate) unsafe fn source_input(p: *const exr_source) -> Result<Source> {
    // SAFETY: host keeps context live throughout the operation or cursor lifetime.
    let s = unsafe { *input(p)? };
    if s.read_at.is_none() {
        return Err(Error::argument("Missing source reader"));
    }
    Ok(Source(s))
}
pub(crate) struct Cursor {
    reader: TxtCursor<'static>,
    control: exr_control,
    current: String,
}
impl Handle for exr_txt_cursor {
    type Data = Cursor;
}

pub(crate) struct Archive {
    reader: SevenZArchive,
    entries: Vec<exr_sevenz_entry>,
    _arena: Arena,
    source: Option<exr_source>,
}
impl Handle for exr_sevenz {
    type Data = Archive;
}
impl Drop for Archive {
    fn drop(&mut self) {
        if let Some(s) = self.source
            && let Some(release) = s.release
        {
            // SAFETY: ownership transferred once, after a successful open. The archive
            // no longer reads at drop, and calls on this handle are serialized.
            unsafe { release(s.context) }
        }
    }
}
fn give_archive(reader: SevenZArchive, source: Option<exr_source>) -> *mut exr_sevenz {
    let mut a = Arena::default();
    let entries = reader
        .entries()
        .iter()
        .map(|e| exr_sevenz_entry {
            path: a.string(&e.path),
            size: e.size,
            is_directory: e.is_directory.into(),
        })
        .collect();
    give::<exr_sevenz>(Archive {
        reader,
        entries,
        _arena: a,
        source,
    })
}
unsafe fn archive_options(p: *const exr_sevenz_options) -> Result<SevenZOptions> {
    if p.is_null() {
        return Ok(SevenZOptions::default());
    }
    // SAFETY: all versions begin with struct_size. Only access the other fields
    // once the advertised prefix includes the entire known version.
    unsafe {
        let o = versioned(p, &[size_of::<exr_sevenz_options>()])?;
        Ok(SevenZOptions {
            max_unpack_size: o.max_unpack_size,
            max_header_size: o.max_header_size,
        })
    }
}

const _: crate::contracts::exr_document_open = exr_document_open;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_open(
    path: *const c_char,
    out: *mut *mut exr_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = give_document(open(string(path)?)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_open_memory = exr_document_open_memory;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_open_memory(
    format: exr_format,
    data: *const c_void,
    size: usize,
    out: *mut *mut exr_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = give_document(open_memory(format_of(format)?, bytes(data, size)?)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_export = exr_document_export;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_export(
    doc: *const exr_document,
    format: exr_format,
    data: *mut *mut c_void,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(data, size)?;
            write_blob(
                out,
                n,
                export_document(&get(doc)?.doc, format_of(format)?, None)?,
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_export_control = exr_document_export_control;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_export_control(
    doc: *const exr_document,
    format: exr_format,
    control: *const exr_control,
    data: *mut *mut c_void,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(data, size)?;
            write_blob(
                out,
                n,
                controlled(control, |c| {
                    export_document(&get(doc)?.doc, format_of(format)?, c)
                })?,
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_export_epub = exr_document_export_epub;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_export_epub(
    doc: *const exr_document,
    control: *const exr_control,
    data: *mut *mut c_void,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(data, size)?;
            write_blob(
                out,
                n,
                controlled(control, |c| export_epub(&get(doc)?.doc, c))?,
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_export_html_bundle = exr_document_export_html_bundle;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_export_html_bundle(
    doc: *const exr_document,
    control: *const exr_control,
    data: *mut *mut c_void,
    size: *mut usize,
    entry_path: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let path = output(entry_path);
            let (out, n) = pair(data, size)?;
            let path = path?;
            let (v, p) = controlled(control, |c| export_html_bundle(&get(doc)?.doc, c))?;
            *path = owned_string(&p);
            write_blob(out, n, v);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_resolve = exr_document_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_resolve(
    doc: *const exr_document,
    chapter: usize,
    uri: *const c_char,
    resource: *mut usize,
    node: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let r = output(resource)?;
            let i = output(node)?;
            *r = usize::MAX;
            *i = usize::MAX;
            let (res, target) = get(doc)?.doc.resolve(chapter, string(uri)?)?;
            *r = res.unwrap_or(usize::MAX);
            *i = target.unwrap_or(usize::MAX);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_resource = exr_document_resource;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_resource(
    doc: *const exr_document,
    resource: usize,
    data: *mut *mut c_void,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(data, size)?;
            write_blob(out, n, get(doc)?.doc.resource_bytes(resource)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_navigation = exr_document_navigation;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_navigation(
    doc: *const exr_document,
    entries: *mut *mut exr_navigation,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(entries, count)?;
            let items = document_navigation(&get(doc)?.doc, None)?;
            let mut a = Arena::default();
            let v = items
                .iter()
                .map(|e| exr_navigation {
                    parent: e.parent.unwrap_or(usize::MAX),
                    part: e.part.unwrap_or(usize::MAX),
                    label: a.string(&e.label),
                    href: a.string(&e.href),
                    base: a.string(&e.base),
                    role: a.string(&e.role),
                })
                .collect();
            let p = a.slice(v);
            *out = a.publish(p);
            *n = items.len();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_navigation_free = exr_navigation_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_navigation_free(entries: *mut exr_navigation, count: usize) {
    value((), || {
        let _ = count;
        release(entries);
        Ok(())
    })
}

const _: crate::contracts::exr_metadata_read_xmp = exr_metadata_read_xmp;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_metadata_read_xmp(
    data: *const c_void,
    size: usize,
    control: *const exr_control,
    entries: *mut *mut exr_metadata_entry,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(entries, count)?;
            let v = controlled(control, |c| {
                read_xmp(slice(data.cast::<u8>(), size, Limits::MAX_XMP_BYTES)?, c)
            })?;
            *out = owned_metadata(&v);
            *n = v.len();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_epub_validate = exr_epub_validate;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_epub_validate(
    path: *const c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { status(error, || validate_epub(string(path)?)) }
}

const _: crate::contracts::exr_epub_validate_memory = exr_epub_validate_memory;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_epub_validate_memory(
    data: *const c_void,
    size: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { status(error, || validate_epub_memory(bytes(data, size)?)) }
}

const _: crate::contracts::exr_epub_metadata_write = exr_epub_metadata_write;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_epub_metadata_write(
    data: *const c_void,
    size: usize,
    changes: *const exr_metadata_entry,
    count: usize,
    cover: *const exr_epub_cover,
    control: *const exr_control,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(out, out_size)?;
            let v = controlled(control, |c| {
                let changes = slice(changes, count, 64)?
                    .iter()
                    .map(|e| Ok((string(e.key)?, optional(e.value)?)))
                    .collect::<Result<Vec<_>>>()?;
                let cover = if cover.is_null() {
                    None
                } else {
                    let b = versioned(cover, &[size_of::<exr_epub_cover>()])?;
                    Some(EpubCover {
                        data: if b.data.is_null() && b.size == 0 {
                            None
                        } else {
                            Some(slice(b.data.cast::<u8>(), b.size, 16 * 1024 * 1024)?)
                        },
                        media_type: optional(b.media_type)?,
                    })
                };
                epub_metadata_write(bytes(data, size)?, &changes, cover.as_ref(), c)
            })?;
            write_blob(out, n, v);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_sevenz_options_defaults = exr_sevenz_options_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_sevenz_options_defaults() -> exr_sevenz_options {
    value(exr_sevenz_options::default(), || {
        let o = SevenZOptions::default();
        Ok(exr_sevenz_options {
            struct_size: size_of::<exr_sevenz_options>(),
            max_unpack_size: o.max_unpack_size,
            max_header_size: o.max_header_size,
        })
    })
}

const _: crate::contracts::exr_sevenz_free = exr_sevenz_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_sevenz_free(archive: *mut exr_sevenz) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(archive));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_sevenz_open = exr_sevenz_open;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_sevenz_open(
    path: *const c_char,
    options: *const exr_sevenz_options,
    out: *mut *mut exr_sevenz,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let reader =
                SevenZArchive::open_with_options(string(path)?, archive_options(options)?)?;
            *out = give_archive(reader, None);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_sevenz_open_source = exr_sevenz_open_source;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_sevenz_open_source(
    source: *const exr_source,
    options: *const exr_sevenz_options,
    out: *mut *mut exr_sevenz,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let s = source_input(source)?;
            let raw = s.0;
            let options = archive_options(options)?;
            let reader = controlled(&raw.control, |c| {
                SevenZArchive::open_shared_with_options(Arc::new(s), options, c)
            })?;
            *out = give_archive(reader, Some(raw));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_sevenz_entries = exr_sevenz_entries;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_sevenz_entries(
    archive: *const exr_sevenz,
    count: *mut usize,
) -> *const exr_sevenz_entry {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let entries = &get(archive)?.entries;
            set(count, entries.len());
            Ok(array_ptr(entries))
        })
    }
}

const _: crate::contracts::exr_sevenz_extract = exr_sevenz_extract;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_sevenz_extract(
    archive: *mut exr_sevenz,
    index: usize,
    data: *mut *mut c_void,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(data, size)?;
            let a = get(archive)?;
            let ctrl = a.source.as_ref().map_or(null(), |s| &raw const s.control);
            write_blob(out, n, controlled(ctrl, |c| a.reader.extract(index, c))?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_scan_source = exr_txt_scan_source;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_scan_source(
    source: *const exr_source,
    paragraph: exr_txt_paragraph_fn,
    context: *mut c_void,
    extent: *mut u64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(extent)?;
            let s = source_input(source)?;
            let paragraph =
                paragraph.ok_or_else(|| Error::argument("Missing paragraph callback"))?;
            *out = controlled(&s.0.control, |c| {
                let extent = scan_txt_source(
                    &s,
                    |offset, t| {
                        let mut err = exr_error::default();
                        let code = paragraph(context, offset, t.as_ptr().cast(), t.len(), &mut err);
                        callback(code, &err)
                    },
                    c,
                )?;
                check_cancelled(c)?;
                Ok(extent)
            })?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_find_source = exr_txt_find_source;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_find_source(
    source: *const exr_source,
    query: *const c_char,
    from: u64,
    start: *mut u64,
    end: *mut u64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let start = output(start)?;
            let end = output(end)?;
            *start = u64::MAX;
            *end = u64::MAX;
            let s = source_input(source)?;
            if let Some((a, b)) = controlled(&s.0.control, |c| {
                find_txt_source(&s, string(query)?, from, c)
            })? {
                *start = a;
                *end = b
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_anchor_create_source = exr_txt_anchor_create_source;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_anchor_create_source(
    source: *const exr_source,
    start: usize,
    end: usize,
    anchor: *mut exr_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(anchor)?;
            let s = source_input(source)?;
            let v = controlled(&s.0.control, |c| {
                txt_anchor_create_source(&s, start, end, c)
            })?;
            let mut a = Arena::default();
            *out = anchor_view(&mut a, &v);
            a.publish(out.exact);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_anchor_resolve_source = exr_txt_anchor_resolve_source;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_anchor_resolve_source(
    source: *const exr_source,
    anchor: *const exr_anchor,
    match_: *mut exr_anchor_match,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(match_)?;
            out.start = usize::MAX;
            out.end = usize::MAX;
            let s = source_input(source)?;
            *out = anchor_match(controlled(&s.0.control, |c| {
                txt_anchor_resolve_source(&s, &anchor_input(input(anchor)?)?, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_cursor_create = exr_txt_cursor_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_cursor_create(
    source: *const exr_source,
    out: *mut *mut exr_txt_cursor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let s = source_input(source)?;
            let control = s.0.control;
            let reader = controlled(&control, |c| TxtCursor::from_shared(Arc::new(s), c))?;
            *out = give::<exr_txt_cursor>(Cursor {
                reader,
                control,
                current: String::new(),
            });
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_cursor_free = exr_txt_cursor_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_cursor_free(cursor: *mut exr_txt_cursor) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(cursor));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_cursor_checkpoint = exr_txt_cursor_checkpoint;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_cursor_checkpoint(
    cursor: *const exr_txt_cursor,
    checkpoint: *mut exr_txt_checkpoint,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(checkpoint)?;
            let v = get(cursor)?.reader.checkpoint()?;
            *out = exr_txt_checkpoint {
                source_offset: v.source_offset,
                projection_offset: v.projection_offset,
                encoding: v.encoding as u32,
                pending_cr: v.pending_cr.into(),
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_cursor_restore = exr_txt_cursor_restore;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_cursor_restore(
    cursor: *mut exr_txt_cursor,
    checkpoint: *const exr_txt_checkpoint,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let v = input(checkpoint)?;
            if v.pending_cr > 1 {
                return Err(Error::argument("Invalid TXT checkpoint flag"));
            }
            let encoding = match v.encoding {
                0 => TxtEncoding::Utf8,
                1 => TxtEncoding::Utf16Le,
                2 => TxtEncoding::Utf16Be,
                _ => return Err(Error::argument("Invalid TXT checkpoint encoding")),
            };
            get_mut(cursor)?.reader.restore(TxtCheckpoint {
                source_offset: v.source_offset,
                projection_offset: v.projection_offset,
                encoding,
                pending_cr: v.pending_cr != 0,
            })
        })
    }
}

const _: crate::contracts::exr_txt_cursor_next = exr_txt_cursor_next;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_cursor_next(
    cursor: *mut exr_txt_cursor,
    offset: *mut u64,
    text: *mut *const c_char,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let offset = output(offset)?;
            let text = output(text)?;
            let n = output(size)?;
            let cursor = get_mut(cursor)?;
            let control = cursor.control;
            if let Some((at, s)) = controlled(&control, |c| cursor.reader.next_paragraph(c))? {
                cursor.current = s;
                *offset = at;
                *n = cursor.current.len();
                *text = cursor.current.as_ptr().cast()
            } else {
                *offset = cursor.reader.extent()
            }
            Ok(())
        })
    }
}
