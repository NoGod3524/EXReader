// SPDX-License-Identifier: MIT
//! Engine-level SQLite library. Each query publishes a single owned arena.
//! Random access sources independently retain the underlying connection.
use crate::{
    document::give_document,
    fixed::{Backend, Gate, give_fixed},
    formats::source_input,
    native,
    raw::*,
    selectors::{anchor_input, anchor_match, anchor_view},
    support::*,
};
use exreader_core::{
    error::{Error, Format, Result},
    fixed::FixedAnchor,
    source::ByteSource,
};
use exreader_library::*;
use std::{
    ffi::{c_char, c_int, c_void},
    ops::Deref,
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
    thread::ThreadId,
};

pub(crate) struct LibraryHandle {
    lib: Library,
    active: Mutex<Option<ThreadId>>,
    ready: Condvar,
}

impl LibraryHandle {
    fn new(lib: Library) -> Self {
        Self {
            lib,
            active: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn enter(&self) -> Result<LibraryGuard<'_>> {
        let me = std::thread::current().id();
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *active == Some(me) {
            return Err(Error::argument("Reentrant library call"));
        }
        while active.is_some() {
            active = self
                .ready
                .wait(active)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *active = Some(me);
        Ok(LibraryGuard { handle: self })
    }

    fn can_close(&self) -> bool {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active.is_none()
    }
}

struct LibraryGuard<'a> {
    handle: &'a LibraryHandle,
}

impl Deref for LibraryGuard<'_> {
    type Target = Library;

    fn deref(&self) -> &Self::Target {
        &self.handle.lib
    }
}

impl Drop for LibraryGuard<'_> {
    fn drop(&mut self) {
        let mut active = self
            .handle
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *active = None;
        self.handle.ready.notify_one();
    }
}

impl Handle for exr_library {
    type Data = LibraryHandle;
}
enum LibraryBytes {}
impl Handle for LibraryBytes {
    type Data = StoredSource;
}
unsafe fn owner<'a>(p: *mut exr_library) -> Result<LibraryGuard<'a>> {
    // SAFETY: valid handle; same-thread callback reentry is rejected while
    // distinct threads serialize cleanly through the handle condition variable.
    unsafe { get(p)? }.enter()
}
unsafe fn read_and_zero_id<'a, T: Copy>(src: *const T, out: *mut i64) -> Result<(T, &'a mut i64)> {
    // SAFETY: copy input before clearing *out so aliased &input->id outputs
    // preserve the existing row ID for updates while still clearing on error.
    let val = unsafe { input(src).copied() };
    // SAFETY: out is an exclusive writable output slot supplied by the caller.
    let slot = unsafe { output(out)? };
    Ok((val?, slot))
}
unsafe extern "C" fn stored_read(
    context: *mut c_void,
    offset: u64,
    buffer: *mut c_void,
    size: usize,
) -> usize {
    value(0, || {
        // SAFETY: the library's source descriptor retains the registered context.
        let s = unsafe { get(context.cast::<LibraryBytes>())? };
        if buffer.is_null()
            || size == 0
            || size > isize::MAX as usize
            || offset > s.len()
            || size as u64 > s.len() - offset
        {
            return Ok(0);
        }
        let mut stack = [0u8; 4096];
        let mut heap = Vec::new();
        let tmp: &mut [u8] = if size <= stack.len() {
            &mut stack[..size]
        } else {
            heap.resize(size, 0);
            &mut heap
        };
        let n = s.read_at(offset, tmp)?;
        if n > 0 {
            // SAFETY: caller provides a writable range of at least `size >= n` bytes.
            unsafe { std::ptr::copy_nonoverlapping(tmp.as_ptr(), buffer.cast::<u8>(), n) };
        }
        Ok(n)
    })
}
unsafe extern "C" fn stored_release(context: *mut c_void) {
    value((), || {
        // SAFETY: the context was published with this exact handle type.
        drop(unsafe { take(context.cast::<LibraryBytes>()) });
        Ok(())
    });
}
fn checkpoint(a: &mut Arena, p: &AudioCheckpoint) -> exr_audio_checkpoint {
    exr_audio_checkpoint {
        track_id: a.string(&p.track_id),
        offset_ms: p.offset_ms,
        rate: p.rate,
    }
}
unsafe fn position_input(p: &exr_audio_checkpoint) -> Result<AudioCheckpoint> {
    // SAFETY: caller guarantees a live checkpoint string throughout the operation.
    let track_id = unsafe { string(p.track_id)? }.to_owned();
    Ok(AudioCheckpoint {
        track_id,
        offset_ms: p.offset_ms,
        rate: p.rate,
    })
}
fn location_view(a: &mut Arena, l: &EpubLocation) -> exr_epub_location {
    exr_epub_location {
        part: l.part,
        path: a.string(&l.path),
        selector: anchor_view(a, &l.selector),
    }
}
unsafe fn read_location(l: &exr_epub_location) -> Result<EpubLocation> {
    // SAFETY: path and selector fields are live for this call.
    unsafe {
        Ok(EpubLocation {
            part: l.part,
            path: string(l.path)?.to_owned(),
            selector: anchor_input(&l.selector)?,
        })
    }
}
fn fixed_view(a: &mut Arena, x: &FixedAnchor) -> exr_fixed_anchor {
    exr_fixed_anchor {
        start: x.start,
        end: x.end,
        page_id: a.string(&x.page_id),
        exact: a.string(&x.exact),
        prefix: a.string(&x.prefix),
        suffix: a.string(&x.suffix),
        exact_size: x.exact.len(),
        prefix_size: x.prefix.len(),
        suffix_size: x.suffix.len(),
    }
}
fn publish<T: Copy + 'static>(mut a: Arena, items: Vec<T>, out: &mut *mut T, n: &mut usize) {
    *n = items.len();
    let p = a.slice(items);
    *out = a.publish(p);
}
unsafe fn open_fixed(
    lib: &Library,
    id: i64,
    p: *const exr_fixed_open_options,
    streaming: bool,
) -> Result<*mut exr_fixed_document> {
    // SAFETY: versioned options, optional PDF password, security result and control
    // descriptors remain live throughout the synchronous open.
    unsafe {
        let opts = native::options(p)?;
        let pdf = native::pdf_options(&opts)?;
        controlled(&raw const opts.control, |c| {
            let document = if streaming {
                lib.fixed_source(id, Some(&pdf), c)?
            } else {
                lib.fixed(id, Some(&pdf), c)?
            };
            let backend: Box<dyn Backend> = match document {
                StoredFixed::Pdf(d) => {
                    set(opts.pdf_security, native::security_info(d.security_info()));
                    d
                }
                StoredFixed::PdfSource(d) => {
                    set(opts.pdf_security, native::security_info(d.security_info()));
                    d
                }
                StoredFixed::Other(d) => d,
            };
            Ok(give_fixed(backend, Rc::new(Gate::default())))
        })
    }
}
const _: crate::contracts::exr_library_open = exr_library_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_open(
    path: *const c_char,
    out: *mut *mut exr_library,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            *slot = give(LibraryHandle::new(Library::open(string(path)?)?));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_close = exr_library_close;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_close(library: *mut exr_library) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(library)?.can_close() {
                drop(take(library));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_source = exr_library_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_source(
    library: *mut exr_library,
    id: i64,
    source: *mut exr_source,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(source)?;
            let src = owner(library)?.source(id)?;
            *slot = exr_source {
                size: src.len(),
                read_at: Some(stored_read),
                release: Some(stored_release),
                context: give::<LibraryBytes>(src).cast(),
                control: exr_control::default(),
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_books = exr_library_books;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_books(
    library: *mut exr_library,
    query: *const c_char,
    books: *mut *mut exr_book,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (p, n) = pair(books, count)?;
            let mut a = Arena::default();
            let items = owner(library)?
                .books(optional(query)?)?
                .iter()
                .map(|b| exr_book {
                    id: b.id,
                    format: b.format as exr_format,
                    title: a.string(&b.title),
                    author: a.string(&b.author),
                    tags: a.string(&b.tags),
                    favorite: b.favorite,
                    status: b.status,
                    position: b.position,
                })
                .collect();
            publish(a, items, p, n);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_update = exr_library_update;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_update(
    library: *mut exr_library,
    book: *const exr_book,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let b = input(book)?;
            owner(library)?.update(&Book {
                id: b.id,
                format: Format::Custom,
                title: string(b.title)?.to_owned(),
                author: optional(b.author)?.unwrap_or_default().to_owned(),
                tags: optional(b.tags)?.unwrap_or_default().to_owned(),
                favorite: b.favorite,
                status: b.status,
                position: b.position,
            })
        })
    }
}

const _: crate::contracts::exr_library_document = exr_library_document;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_document(
    library: *mut exr_library,
    id: i64,
    doc: *mut *mut exr_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(doc)?;
            *slot = give_document(owner(library)?.document(id)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_cover = exr_library_cover;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_cover(
    library: *mut exr_library,
    id: i64,
    data: *const c_void,
    size: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            if size > 8 * 1024 * 1024 {
                return Err(Error::argument("Cover exceeds 8 MiB"));
            }
            owner(library)?.cover(
                id,
                if size == 0 {
                    None
                } else {
                    Some(bytes(data, size)?)
                },
            )
        })
    }
}

const _: crate::contracts::exr_library_blob = exr_library_blob;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_blob(
    library: *mut exr_library,
    id: i64,
    cover: c_int,
    data: *mut *mut c_void,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (p, n) = pair(data, size)?;
            let buf = owner(library)?.blob(id, cover != 0)?;
            *n = buf.len();
            *p = owned_slice(buf).cast();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_epub_info_get = exr_library_epub_info_get;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_epub_info_get(
    library: *mut exr_library,
    id: i64,
    info: *mut exr_library_epub_info,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = sized_output(info)?;
            slot.struct_size = size_of::<exr_library_epub_info>();
            let x = owner(library)?.epub_info_get(id)?;
            slot.bounded_storage = x.bounded_storage.into();
            slot.global_extent_known = x.global_extent_known.into();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_epub_progress = exr_library_epub_progress;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_epub_progress(
    library: *mut exr_library,
    id: i64,
    location: *const exr_epub_location,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            owner(library)?.epub_progress(id, &read_location(input(location)?)?)
        })
    }
}

const _: crate::contracts::exr_library_epub_progress_get = exr_library_epub_progress_get;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_epub_progress_get(
    library: *mut exr_library,
    id: i64,
    location: *mut exr_epub_location,
    present: *mut c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let l = output(location)?;
            let found = output(present)?;
            let (x, exists) = owner(library)?.epub_progress_get(id)?;
            if exists {
                let mut a = Arena::default();
                *l = location_view(&mut a, &x);
                a.publish(l.path);
                *found = 1;
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_epub_note = exr_library_epub_note;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_epub_note(
    library: *mut exr_library,
    note: *const exr_epub_note,
    id: *mut i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (x, slot) = read_and_zero_id(note, id)?;
            let loc = if x.location.selector.exact.is_null() {
                EpubLocation::default()
            } else {
                read_location(&x.location)?
            };
            *slot = owner(library)?.epub_note(&EpubNote {
                id: x.id,
                book_id: x.book_id,
                location: loc,
                text: string(x.text)?.to_owned(),
            })?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_progress = exr_library_progress;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_progress(
    library: *mut exr_library,
    book_id: i64,
    point: *const exr_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            owner(library)?.progress(book_id, &anchor_input(input(point)?)?)
        })
    }
}

const _: crate::contracts::exr_library_progress_get = exr_library_progress_get;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_progress_get(
    library: *mut exr_library,
    book_id: i64,
    point: *mut exr_anchor,
    state: *mut exr_anchor_state,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let p = output(point)?;
            let state = output(state)?;
            let (x, s) = owner(library)?.progress_get(book_id)?;
            let mut a = Arena::default();
            *p = anchor_view(&mut a, &x);
            a.publish(p.exact);
            *state = s as exr_anchor_state;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_note = exr_library_note;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_note(
    library: *mut exr_library,
    note: *const exr_note,
    id: *mut i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (x, slot) = read_and_zero_id(note, id)?;
            let anchor = if x.anchor.exact.is_null() {
                Default::default()
            } else {
                anchor_input(&x.anchor)?
            };
            *slot = owner(library)?.note(&Note {
                id: x.id,
                book_id: x.book_id,
                start: x.start,
                end: x.end,
                text: string(x.text)?.to_owned(),
                anchor,
            })?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_fixed_note = exr_library_fixed_note;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_fixed_note(
    library: *mut exr_library,
    note: *const exr_fixed_note,
    control: *const exr_control,
    id: *mut i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (x, slot) = read_and_zero_id(note, id)?;
            let anchor = FixedAnchor {
                start: x.start,
                end: x.end,
                page_id: String::new(),
                exact: String::new(),
                prefix: String::new(),
                suffix: String::new(),
            };
            let note = FixedNote {
                id: x.id,
                book_id: x.book_id,
                page: x.page,
                start: x.start,
                end: x.end,
                text: string(x.text)?.to_owned(),
                anchor,
            };
            let lib = owner(library)?;
            *slot = with_control(control, |c| lib.fixed_note(&note, c))?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_reanchor = exr_library_reanchor;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_reanchor(
    library: *mut exr_library,
    book_id: i64,
    fallback_position: usize,
    control: *const exr_control,
    report: *mut exr_library_relocation,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(report)?;
            let lib = owner(library)?;
            let r = with_control(control, |c| lib.reanchor(book_id, fallback_position, c))?;
            let notes = r
                .notes
                .iter()
                .map(|x| exr_note_relocation {
                    note_id: x.note_id,
                    previous_start: x.previous_start,
                    previous_end: x.previous_end,
                    match_: anchor_match(x.anchor_match),
                })
                .collect();
            *slot = exr_library_relocation {
                previous_size: r.previous_size,
                text_size: r.text_size,
                previous_position: r.previous_position,
                position: r.position,
                progress: anchor_match(r.progress),
                notes: owned_slice(notes),
                note_count: r.notes.len(),
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_audio_resume = exr_library_audio_resume;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_audio_resume(
    library: *mut exr_library,
    audio_id: *const c_char,
    position: *const exr_audio_checkpoint,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            owner(library)?.audio_resume(string(audio_id)?, &position_input(input(position)?)?)
        })
    }
}

const _: crate::contracts::exr_library_audio_resume_get = exr_library_audio_resume_get;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_audio_resume_get(
    library: *mut exr_library,
    audio_id: *const c_char,
    position: *mut exr_audio_checkpoint,
    found: *mut c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let p = output(position)?;
            let f = output(found)?;
            if let Some(x) = owner(library)?.audio_resume_get(string(audio_id)?)? {
                let mut a = Arena::default();
                *p = checkpoint(&mut a, &x);
                a.publish(p.track_id);
                *f = 1;
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_audio_bookmark = exr_library_audio_bookmark;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_audio_bookmark(
    library: *mut exr_library,
    audio_id: *const c_char,
    bookmark: *const exr_audio_bookmark,
    id: *mut i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (x, slot) = read_and_zero_id(bookmark, id)?;
            let b = AudioBookmark {
                id: x.id,
                label: optional(x.label)?.unwrap_or_default().to_owned(),
                position: position_input(&x.position)?,
            };
            *slot = owner(library)?.audio_bookmark(string(audio_id)?, &b)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_audio_bookmarks = exr_library_audio_bookmarks;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_audio_bookmarks(
    library: *mut exr_library,
    audio_id: *const c_char,
    bookmarks: *mut *mut exr_audio_bookmark,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (p, n) = pair(bookmarks, count)?;
            let mut a = Arena::default();
            let items = owner(library)?
                .audio_bookmarks(string(audio_id)?)?
                .iter()
                .map(|x| exr_audio_bookmark {
                    id: x.id,
                    label: a.string(&x.label),
                    position: checkpoint(&mut a, &x.position),
                })
                .collect();
            publish(a, items, p, n);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_notes = exr_library_notes;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_notes(
    library: *mut exr_library,
    book_id: i64,
    notes: *mut *mut exr_note,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (p, n) = pair(notes, count)?;
            let mut a = Arena::default();
            let items = owner(library)?
                .notes(book_id)?
                .iter()
                .map(|x| exr_note {
                    id: x.id,
                    book_id: x.book_id,
                    text: a.string(&x.text),
                    start: x.start,
                    end: x.end,
                    anchor: anchor_view(&mut a, &x.anchor),
                })
                .collect();
            publish(a, items, p, n);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_epub_notes = exr_library_epub_notes;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_epub_notes(
    library: *mut exr_library,
    book_id: i64,
    notes: *mut *mut exr_epub_note,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (p, n) = pair(notes, count)?;
            let mut a = Arena::default();
            let items = owner(library)?
                .epub_notes(book_id)?
                .iter()
                .map(|x| exr_epub_note {
                    id: x.id,
                    book_id: x.book_id,
                    text: a.string(&x.text),
                    location: location_view(&mut a, &x.location),
                })
                .collect();
            publish(a, items, p, n);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_fixed_notes = exr_library_fixed_notes;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_fixed_notes(
    library: *mut exr_library,
    book_id: i64,
    notes: *mut *mut exr_fixed_note,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (p, n) = pair(notes, count)?;
            let mut a = Arena::default();
            let items = owner(library)?
                .fixed_notes(book_id)?
                .iter()
                .map(|x| exr_fixed_note {
                    id: x.id,
                    book_id: x.book_id,
                    text: a.string(&x.text),
                    page: x.page,
                    start: x.start,
                    end: x.end,
                    anchor: fixed_view(&mut a, &x.anchor),
                })
                .collect();
            publish(a, items, p, n);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_books_free = exr_books_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_books_free(books: *mut exr_book, count: usize) {
    let _ = count;
    value((), || {
        release(books);
        Ok(())
    })
}

const _: crate::contracts::exr_notes_free = exr_notes_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_notes_free(notes: *mut exr_note, count: usize) {
    let _ = count;
    value((), || {
        release(notes);
        Ok(())
    })
}

const _: crate::contracts::exr_audio_bookmarks_free = exr_audio_bookmarks_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_bookmarks_free(
    bookmarks: *mut exr_audio_bookmark,
    count: usize,
) {
    let _ = count;
    value((), || {
        release(bookmarks);
        Ok(())
    })
}

const _: crate::contracts::exr_epub_notes_free = exr_epub_notes_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_epub_notes_free(notes: *mut exr_epub_note, count: usize) {
    let _ = count;
    value((), || {
        release(notes);
        Ok(())
    })
}

const _: crate::contracts::exr_fixed_notes_free = exr_fixed_notes_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_notes_free(notes: *mut exr_fixed_note, count: usize) {
    let _ = count;
    value((), || {
        release(notes);
        Ok(())
    })
}

const _: crate::contracts::exr_audio_checkpoint_free = exr_audio_checkpoint_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_audio_checkpoint_free(position: *mut exr_audio_checkpoint) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            release(input(position)?.track_id);
            set(position, exr_audio_checkpoint::default());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_epub_location_free = exr_epub_location_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_epub_location_free(location: *mut exr_epub_location) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            let loc = input(location)?;
            release(loc.path);
            release(loc.selector.exact);
            set(location, exr_epub_location::default());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_relocation_free = exr_library_relocation_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_relocation_free(report: *mut exr_library_relocation) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            release(input(report)?.notes);
            set(report, exr_library_relocation::default());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_delete = exr_library_delete;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_delete(
    library: *mut exr_library,
    id: i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.delete(id)) }
}

const _: crate::contracts::exr_library_remove_note = exr_library_remove_note;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_remove_note(
    library: *mut exr_library,
    id: i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.remove_note(id)) }
}

const _: crate::contracts::exr_library_remove_audio_bookmark = exr_library_remove_audio_bookmark;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_remove_audio_bookmark(
    library: *mut exr_library,
    id: i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.remove_audio_bookmark(id)) }
}

const _: crate::contracts::exr_library_remove_epub_note = exr_library_remove_epub_note;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_remove_epub_note(
    library: *mut exr_library,
    id: i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.remove_epub_note(id)) }
}

const _: crate::contracts::exr_library_remove_fixed_note = exr_library_remove_fixed_note;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_remove_fixed_note(
    library: *mut exr_library,
    id: i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.remove_fixed_note(id)) }
}

const _: crate::contracts::exr_library_backup = exr_library_backup;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_backup(
    library: *mut exr_library,
    path: *const c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.backup(string(path)?)) }
}

const _: crate::contracts::exr_library_clear_audio = exr_library_clear_audio;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_clear_audio(
    library: *mut exr_library,
    audio_id: *const c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.clear_audio(string(audio_id)?)) }
}

const _: crate::contracts::exr_library_clear_progress = exr_library_clear_progress;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_clear_progress(
    library: *mut exr_library,
    book_id: i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.clear_progress(book_id)) }
}

const _: crate::contracts::exr_library_fixed_progress = exr_library_fixed_progress;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_fixed_progress(
    library: *mut exr_library,
    book_id: i64,
    page: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.fixed_progress(book_id, page)) }
}

const _: crate::contracts::exr_library_note_text = exr_library_note_text;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_note_text(
    library: *mut exr_library,
    note_id: i64,
    text: *const c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe { status(error, || owner(library)?.note_text(note_id, string(text)?)) }
}

const _: crate::contracts::exr_library_fixed_source = exr_library_fixed_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_fixed_source(
    library: *mut exr_library,
    id: i64,
    options: *const exr_fixed_open_options,
    out: *mut *mut exr_fixed_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let lib = owner(library)?;
            *slot = open_fixed(&lib, id, options, true)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_fixed = exr_library_fixed;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_fixed(
    library: *mut exr_library,
    id: i64,
    options: *const exr_fixed_open_options,
    out: *mut *mut exr_fixed_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(out)?;
            let lib = owner(library)?;
            *slot = open_fixed(&lib, id, options, false)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_import_unique = exr_library_import_unique;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_import_unique(
    library: *mut exr_library,
    format: exr_format,
    data: *const c_void,
    size: usize,
    title: *const c_char,
    id: *mut i64,
    created: *mut c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(id)?;
            let made = output(created)?;
            let (v, inserted) = owner(library)?.import_unique(
                format_of(format)?,
                bytes(data, size)?,
                optional(title)?,
            )?;
            *slot = v;
            *made = inserted.into();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_import = exr_library_import;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_import(
    library: *mut exr_library,
    format: exr_format,
    data: *const c_void,
    size: usize,
    title: *const c_char,
    id: *mut i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(id)?;
            *slot =
                owner(library)?.import(format_of(format)?, bytes(data, size)?, optional(title)?)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_import_file_unique = exr_library_import_file_unique;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_import_file_unique(
    library: *mut exr_library,
    format: exr_format,
    path: *const c_char,
    title: *const c_char,
    id: *mut i64,
    created: *mut c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(id)?;
            let made = output(created)?;
            let (v, inserted) = owner(library)?.import_file_unique(
                format_of(format)?,
                string(path)?,
                optional(title)?,
                None,
            )?;
            *slot = v;
            *made = inserted.into();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_import_file = exr_library_import_file;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_import_file(
    library: *mut exr_library,
    format: exr_format,
    path: *const c_char,
    title: *const c_char,
    id: *mut i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(id)?;
            *slot = owner(library)?.import_file(
                format_of(format)?,
                string(path)?,
                optional(title)?,
                None,
            )?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_import_source_unique = exr_library_import_source_unique;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_import_source_unique(
    library: *mut exr_library,
    format: exr_format,
    source: *const exr_source,
    title: *const c_char,
    id: *mut i64,
    created: *mut c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(id)?;
            let made = output(created)?;
            let (v, inserted) = {
                let src: Arc<dyn ByteSource> = Arc::new(source_input(source)?);
                let lib = owner(library)?;
                with_control(&raw const input(source)?.control, |c| {
                    lib.import_seekable(format_of(format)?, &src, optional(title)?, true, c)
                })?
            };
            *slot = v;
            *made = inserted.into();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_library_import_source = exr_library_import_source;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_library_import_source(
    library: *mut exr_library,
    format: exr_format,
    source: *const exr_source,
    title: *const c_char,
    id: *mut i64,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let slot = output(id)?;
            *slot = {
                let src: Arc<dyn ByteSource> = Arc::new(source_input(source)?);
                let lib = owner(library)?;
                with_control(&raw const input(source)?.control, |c| {
                    lib.import_seekable(format_of(format)?, &src, optional(title)?, false, c)
                })?
                .0
            };
            Ok(())
        })
    }
}
