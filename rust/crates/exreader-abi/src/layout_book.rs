// SPDX-License-Identifier: MIT
//! Lazy publication directories, synchronous part providers and stable metadata.
use crate::{
    document::give_pub_part,
    formats::{Source, source_input},
    raw::*,
    selectors::{anchor_input, anchor_view, point_input, point_output, point_view},
    support::*,
};
use exreader_core::{
    document::{DocNavigation, Target},
    error::{Error, Format, Limits, Result},
    source::{ByteSource, FileSource},
    text::Direction,
};
use exreader_reflow::{
    layout::TextPosition,
    pager::{
        ContentAnchor, ContentEndpoint, IndexCursor, IndexStats, Part, Publication, RangeUnit,
        TextRange,
    },
};
use std::{
    cell::{RefCell, RefMut},
    ffi::{c_char, c_uint, c_void},
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering},
    },
};

static NEXT_PUB_ID: AtomicU64 = AtomicU64::new(1);

struct Lease {
    context: AtomicPtr<c_void>,
    release: exr_context_release_fn,
    armed: AtomicBool,
}
impl Lease {
    fn new(context: *mut c_void, release: exr_context_release_fn) -> Self {
        Self {
            context: AtomicPtr::new(context),
            release,
            armed: AtomicBool::new(false),
        }
    }
    fn context(&self) -> *mut c_void {
        self.context.load(Ordering::Relaxed)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if self.armed.load(Ordering::Acquire)
            && let Some(f) = self.release
        {
            // SAFETY: this is the last owning reference after a successful open.
            unsafe { f(self.context()) }
        }
    }
}
struct BookSource {
    reader: Source,
    lease: Lease,
    control: exr_control,
    reads: AtomicU64,
}
// SAFETY: BookSource is used synchronously on the calling host thread.
unsafe impl Send for BookSource {}
// SAFETY: BookSource is used synchronously on the calling host thread.
unsafe impl Sync for BookSource {}
impl ByteSource for BookSource {
    fn size(&self) -> u64 {
        self.reader.size()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let n = self.reader.read_at(offset, buf)?;
        let done = self.reads.fetch_add(1, Ordering::Relaxed) + 1;
        // SAFETY: source control callbacks remain live until publication release.
        unsafe {
            with_control(&self.control, |c| {
                if let Some(ctrl) = c {
                    ctrl.poll(exreader_core::error::Stage::Read, done, 0)?;
                }
                Ok(())
            })?;
        }
        Ok(n)
    }
}

pub(crate) struct Book {
    pub(crate) id: u64,
    pub(crate) book: Publication,
    source_control: exr_control,
    arena: Arena,
    title: *const c_char,
    parts: Vec<exr_part>,
    toc: Option<Vec<exr_toc_entry>>,
    navigation: Option<Vec<exr_navigation>>,
    notes: Option<(Vec<exr_footnote>, Vec<exr_footnote_reference>)>,
    missing: Vec<exr_target>,
    missed: Arena,
}
impl Handle for exr_publication {
    type Data = RefCell<Book>;
}
pub(crate) unsafe fn borrow_book<'a>(p: *const exr_publication) -> Result<RefMut<'a, Book>> {
    // SAFETY: the checked handle stays live throughout this serialized request.
    unsafe { get(p)? }
        .try_borrow_mut()
        .map_err(|_| Error::argument("Reentrant publication request"))
}
fn target_view(a: &mut Arena, t: &Target) -> exr_target {
    exr_target {
        part: t.part.unwrap_or(usize::MAX),
        fragment: a.string(&t.fragment),
        offset: t.offset.unwrap_or(usize::MAX),
    }
}
impl Book {
    fn sync_missing(&mut self) {
        self.missed = Arena::default();
        self.missing = self
            .book
            .missing_targets()
            .iter()
            .map(|v| target_view(&mut self.missed, v))
            .collect();
    }
}
fn give_book(book: Publication, titles: &[String]) -> *mut exr_publication {
    give_book_with_control(book, titles, exr_control::default())
}
fn give_book_with_control(
    book: Publication,
    titles: &[String],
    source_control: exr_control,
) -> *mut exr_publication {
    let book = book.require_renderable_images();
    let mut arena = Arena::default();
    let title = arena.string(book.title());
    let parts = book
        .parts()
        .iter()
        .enumerate()
        .map(|(i, v)| exr_part {
            id: arena.string(&v.id),
            path: arena.string(&v.path),
            title: arena.string(titles.get(i).map_or("", String::as_str)),
            in_reading_order: v.linear.into(),
        })
        .collect();
    give(RefCell::new(Book {
        id: NEXT_PUB_ID.fetch_add(1, Ordering::Relaxed),
        book,
        source_control,
        title,
        parts,
        arena,
        toc: None,
        navigation: None,
        notes: None,
        missing: Vec::new(),
        missed: Arena::default(),
    }))
}
unsafe fn from_provider(p: *const exr_publication_input) -> Result<*mut exr_publication> {
    // SAFETY: each directory range and terminated field is borrowed only during
    // creation. The closure retains just the callback and its context lease.
    unsafe {
        let c = input(p)?;
        let load = c
            .load
            .ok_or_else(|| Error::argument("Missing publication loader"))?;
        let mut titles = Vec::new();
        let mut title_bytes = 0;
        let mut parts = Vec::new();
        for part in slice(c.parts, c.part_count, 10_000)? {
            parts.push(Part {
                id: optional(part.id)?.unwrap_or_default().into(),
                path: optional(part.path)?.unwrap_or_default().into(),
                linear: part.in_reading_order != 0,
            });
            // Part titles stay in the C directory, outside the engine's checks.
            let title = optional(part.title)?.unwrap_or_default();
            title_bytes += title.len() + 1;
            if title.len() > 65_536 || title_bytes > Limits::MAX_DIRECTORY_STRING_BYTES {
                return Err(Error::limit("Publication part titles exceed limit"));
            }
            titles.push(title.to_owned());
        }
        let mut nav = Vec::new();
        for v in slice(c.navigation, c.navigation_count, 10_000)? {
            nav.push(DocNavigation {
                parent: (v.parent != usize::MAX).then_some(v.parent),
                part: (v.part != usize::MAX).then_some(v.part),
                label: optional(v.label)?.unwrap_or_default().into(),
                href: optional(v.href)?.unwrap_or_default().into(),
                base: optional(v.base)?.unwrap_or_default().into(),
                role: optional(v.role)?.unwrap_or_default().into(),
                play_order: None,
            });
        }
        let lease = Arc::new(Lease::new(c.context, c.release));
        let user = lease.clone();
        let loader = Arc::new(move |part| {
            let mut d = null_mut();
            let mut e = exr_error::default();
            let status = load(user.context(), part, &mut d, &mut e);
            let result = take(d);
            callback(status, &e)?;
            Ok(result
                .ok_or_else(|| Error::format("Part loader returned no document"))?
                .doc)
        });
        let book = Publication::create_with_navigation(
            optional(c.title)?.unwrap_or_default(),
            parts,
            Direction::Ltr,
            loader,
            nav,
        )?;
        let p = give_book(book, &titles);
        lease.armed.store(true, Ordering::Release);
        Ok(p)
    }
}
unsafe fn from_source(
    source: *const exr_source,
    pass: Option<&str>,
) -> Result<*mut exr_publication> {
    // SAFETY: validate the callback before transferring its context on success.
    unsafe {
        let c = input(source)?;
        let reader = Arc::new(BookSource {
            reader: source_input(source)?,
            lease: Lease::new(c.context, c.release),
            control: c.control,
            reads: AtomicU64::new(0),
        });
        let book = controlled(&c.control, |_| {
            Publication::open_source_with_passphrase(reader.clone(), pass)
        })?;
        let p = give_book_with_control(book, &[], c.control);
        reader.lease.armed.store(true, Ordering::Release);
        Ok(p)
    }
}

const _: crate::contracts::exr_publication_create = exr_publication_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_create(
    input: *const exr_publication_input,
    out: *mut *mut exr_publication,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = from_provider(input)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_free = exr_publication_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_free(publication: *mut exr_publication) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            // A callback of an active request must not free its own publication.
            drop(borrow_book(publication)?);
            drop(take(publication));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_title = exr_publication_title;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_title(
    publication: *const exr_publication,
) -> *const c_char {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(null(), || Ok(borrow_book(publication)?.title)) }
}

const _: crate::contracts::exr_publication_parts = exr_publication_parts;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_parts(
    publication: *const exr_publication,
    count: *mut usize,
) -> *const exr_part {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let b = borrow_book(publication)?;
            set(count, b.parts.len());
            Ok(array_ptr(&b.parts))
        })
    }
}

const _: crate::contracts::exr_publication_page_progression = exr_publication_page_progression;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_page_progression(
    publication: *const exr_publication,
) -> exr_direction {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(1, || {
            Ok(borrow_book(publication)?.book.page_progression() as _)
        })
    }
}

const _: crate::contracts::exr_publication_load = exr_publication_load;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_load(
    publication: *mut exr_publication,
    part: usize,
    out: *mut *mut exr_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let b = borrow_book(publication)?;
            let ctl = b.source_control;
            let doc = with_control(&ctl, |c| b.book.load_with_control(part, c))?;
            *p = give_pub_part(doc, b.id, part);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_rendition = exr_publication_rendition;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_rendition(
    publication: *const exr_publication,
    part: usize,
    out: *mut exr_part_rendition,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let r = borrow_book(publication)?.book.rendition(part)?;
            *p = exr_part_rendition {
                layout: r.fixed.into(),
                spread: r.spread as _,
                viewport_width: r.viewport_width,
                viewport_height: r.viewport_height,
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_spreads = exr_publication_spreads;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_spreads(
    publication: *const exr_publication,
    spreads: *mut *mut exr_spread,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(spreads, count)?;
            let v = borrow_book(publication)?
                .book
                .spreads()
                .into_iter()
                .map(|s| exr_spread {
                    left: s.left.unwrap_or(usize::MAX),
                    right: s.right.unwrap_or(usize::MAX),
                    flags: s.flags,
                })
                .collect::<Vec<_>>();
            *n = v.len();
            *p = owned_slice(v);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_toc_insert_before = exr_publication_toc_insert_before;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_toc_insert_before(
    publication: *mut exr_publication,
    part: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(part, usize::MAX);
            let p = output(part)?;
            *p = borrow_book(publication)?
                .book
                .try_toc_insert_before(None)?
                .unwrap_or(usize::MAX);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_navigation = exr_publication_navigation;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_navigation(
    publication: *mut exr_publication,
    entries: *mut *const exr_navigation,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(entries, null());
            set(count, 0);
            let (p, n) = (output(entries)?, output(count)?);
            let mut b = borrow_book(publication)?;
            if b.navigation.is_none() {
                let ctl = b.source_control;
                let nav = with_control(&ctl, |c| b.book.navigation(c))?;
                let a = &mut b.arena;
                b.navigation = Some(
                    nav.iter()
                        .map(|v| exr_navigation {
                            parent: v.parent.unwrap_or(usize::MAX),
                            part: v.part.unwrap_or(usize::MAX),
                            label: a.string(&v.label),
                            href: a.string(&v.href),
                            base: a.string(&v.base),
                            role: a.string(&v.role),
                        })
                        .collect(),
                )
            }
            let v = b.navigation.as_deref().unwrap_or_default();
            *n = v.len();
            *p = array_ptr(v);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_toc = exr_publication_toc;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_toc(
    publication: *mut exr_publication,
    entries: *mut *const exr_toc_entry,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(entries, null());
            set(count, 0);
            let (p, n) = (output(entries)?, output(count)?);
            let mut b = borrow_book(publication)?;
            if b.toc.is_none() {
                let ctl = b.source_control;
                let toc = with_control(&ctl, |c| b.book.try_toc(c))?;
                let a = &mut b.arena;
                b.toc = Some(
                    toc.iter()
                        .map(|v| exr_toc_entry {
                            title: a.string(&v.title),
                            target: target_view(a, &v.target),
                            source: v.source as _,
                            level: v.level,
                            play_order: v.play_order.unwrap_or(usize::MAX),
                        })
                        .collect(),
                )
            }
            let v = b.toc.as_deref().unwrap_or_default();
            *n = v.len();
            *p = array_ptr(v);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_footnotes = exr_publication_footnotes;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_footnotes(
    publication: *mut exr_publication,
    footnotes: *mut *const exr_footnote,
    count: *mut usize,
    references: *mut *const exr_footnote_reference,
    reference_count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(footnotes, null());
            set(count, 0);
            set(references, null());
            set(reference_count, 0);
            let (p, n, q, m) = (
                output(footnotes)?,
                output(count)?,
                output(references)?,
                output(reference_count)?,
            );
            let mut b = borrow_book(publication)?;
            if b.notes.is_none() {
                let ctl = b.source_control;
                let (notes, refs) = with_control(&ctl, |c| b.book.try_footnotes(c))?;
                let a = &mut b.arena;
                let notes = notes
                    .iter()
                    .map(|v| exr_footnote {
                        id: a.string(&v.id),
                        label: a.string(&v.label),
                        target_part: v.target_part,
                        target_offset: v.target_offset,
                        text: a.string(&v.text),
                    })
                    .collect();
                let refs = refs
                    .iter()
                    .map(|v| exr_footnote_reference {
                        part: v.part,
                        start: v.start,
                        end: v.end,
                        footnote: v.footnote,
                    })
                    .collect();
                b.notes = Some((notes, refs))
            }
            if let Some((notes, refs)) = &b.notes {
                *p = array_ptr(notes);
                *n = notes.len();
                *q = array_ptr(refs);
                *m = refs.len();
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_resolve_href = exr_publication_resolve_href;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_resolve_href(
    publication: *const exr_publication,
    base: *const c_char,
    href: *const c_char,
    fragment: *mut c_char,
    target: *mut exr_target,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(target)?;
            o.part = usize::MAX;
            o.offset = usize::MAX;
            if fragment.is_null() {
                return Err(Error::argument("Missing fragment buffer"));
            }
            *fragment = 0;
            let t = borrow_book(publication)?
                .book
                .resolve_href(optional(base)?.unwrap_or_default(), string(href)?)?;
            if t.fragment.len() >= 2048 {
                return Err(Error::limit("Target fragment too long"));
            }
            std::ptr::copy_nonoverlapping(t.fragment.as_ptr(), fragment.cast(), t.fragment.len());
            *fragment.add(t.fragment.len()) = 0;
            *o = exr_target {
                part: t.part.unwrap_or(usize::MAX),
                fragment,
                offset: t.offset.unwrap_or(usize::MAX),
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_locate = exr_publication_locate;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_locate(
    publication: *mut exr_publication,
    target: *const exr_target,
    location: *mut exr_location,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let mut b = borrow_book(publication)?;
            let o = match output(location) {
                Ok(o) => {
                    *o = exr_location {
                        part: usize::MAX,
                        offset: usize::MAX,
                        state: EXR_LINK_PART_MISSING,
                    };
                    o
                }
                Err(e) => {
                    b.book.record_locate_error();
                    return Err(e);
                }
            };
            let v = match input(target) {
                Ok(v) => v,
                Err(e) => {
                    b.book.record_locate_error();
                    return Err(e);
                }
            };
            let t = Target {
                part: (v.part != usize::MAX).then_some(v.part),
                fragment: match optional(v.fragment) {
                    Ok(f) => f.unwrap_or_default().into(),
                    Err(e) => {
                        b.book.record_locate_error();
                        return Err(e);
                    }
                },
                offset: (v.offset != usize::MAX).then_some(v.offset),
            };
            let old = b.book.locate_report();
            let result = b.book.locate(&t);
            let updated = b.book.locate_report();
            b.sync_missing();
            if v.part == usize::MAX && old.missing_part != updated.missing_part {
                *o = exr_location {
                    part: usize::MAX,
                    offset: usize::MAX,
                    state: EXR_LINK_PART_MISSING,
                };
                return Ok(());
            }
            *o = exr_location {
                part: v.part,
                offset: result?,
                state: if old.missing_anchor != updated.missing_anchor {
                    EXR_LINK_ANCHOR_MISSING
                } else {
                    EXR_LINK_FOUND
                },
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_locate_report = exr_publication_locate_report;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_locate_report(
    publication: *const exr_publication,
) -> exr_locate_report {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(Default::default(), || {
            let s = borrow_book(publication)?.book.locate_report();
            Ok(exr_locate_report {
                total_entries: s.total_entries,
                resolved_exact: s.resolved_exact,
                resolved_part_start: s.resolved_part_start,
                missing_part: s.missing_part,
                missing_anchor: s.missing_anchor,
            })
        })
    }
}

const _: crate::contracts::exr_publication_locate_report_reset =
    exr_publication_locate_report_reset;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_locate_report_reset(publication: *mut exr_publication) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            borrow_book(publication)?.book.locate_report_reset();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_missing_targets = exr_publication_missing_targets;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_missing_targets(
    publication: *const exr_publication,
    count: *mut usize,
) -> *const exr_target {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let h = borrow_book(publication)?;
            set(count, h.missing.len());
            Ok(array_ptr(&h.missing))
        })
    }
}

const _: crate::contracts::exr_publication_target_at = exr_publication_target_at;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_target_at(
    publication: *mut exr_publication,
    part: usize,
    offset: usize,
    entry: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(entry)?;
            *o = usize::MAX;
            let mut b = borrow_book(publication)?;
            let d = b.book.load(part)?;
            if !d.text().is_char_boundary(offset) {
                return Err(Error::argument("Invalid part offset"));
            }
            *o = b.book.target_at(part, offset).unwrap_or(usize::MAX);
            b.sync_missing();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_media_overlay = exr_publication_media_overlay;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_media_overlay(
    publication: *mut exr_publication,
    part: usize,
    overlay: *mut *mut exr_media_overlay,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(overlay)?;
            let Some(m) = borrow_book(publication)?
                .book
                .load_media_overlay(part, None)?
            else {
                return Ok(());
            };
            let mut a = Arena::default();
            let clips = m
                .clips
                .iter()
                .map(|v| exr_overlay_clip {
                    par_id: a.string(&v.par_id),
                    text_path: a.string(&v.text_path),
                    fragment: a.string(&v.fragment),
                    text_part: v.text_part.unwrap_or(usize::MAX),
                    text_start: v.text_start.unwrap_or(usize::MAX),
                    text_end: v.text_end.unwrap_or(usize::MAX),
                    audio_path: a.string(&v.audio_path),
                    clip_begin_ms: v.clip_begin_ms,
                    clip_end_ms: v.clip_end_ms,
                    audio_present: v.audio_present.into(),
                })
                .collect();
            let item = exr_media_overlay {
                smil_path: a.string(&m.smil_path),
                duration_ms: m.duration_ms,
                active_class: a.string(&m.active_class),
                playback_active_class: a.string(&m.playback_active_class),
                clips: a.slice(clips),
                clip_count: m.clips.len(),
                missing_audio: m.missing_audio,
                unresolved_text: m.unresolved_text,
            };
            let root = a.slice(vec![item]);
            *p = a.publish(root);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_media_overlay_free = exr_media_overlay_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_media_overlay_free(overlay: *mut exr_media_overlay) {
    value((), || {
        release(overlay);
        Ok(())
    })
}

// File publications choose the book parser for MOBI and FB2 extensions.
// Every other path is tried as an EPUB source, including extensionless ZIPs.
fn open_indexed_path(path: &str, passphrase: Option<&str>) -> Result<Publication> {
    let source = Arc::new(FileSource::open(path)?);
    match exreader_formats::detect_format(path) {
        Some(format @ (Format::Mobi | Format::Fb2)) => {
            Publication::open_format_source(format, source, None)
        }
        _ => Publication::open_source_with_passphrase(source, passphrase),
    }
}

fn indexed_format(format: exr_format, size: usize) -> Result<Format> {
    match format {
        EXR_MOBI | EXR_FB2 | EXR_EPUB if size == 0 => Err(Error::argument("Invalid book bytes")),
        EXR_MOBI | EXR_FB2 | EXR_EPUB => format_of(format),
        _ => Err(Error::format(
            "Indexed loading accepts EPUB, MOBI/KF8 and FB2",
        )),
    }
}

const _: crate::contracts::exr_publication_open = exr_publication_open;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_open(
    path: *const c_char,
    out: *mut *mut exr_publication,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = give_book(open_indexed_path(string(path)?, None)?, &[]);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_open_source = exr_publication_open_source;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_open_source(
    source: *const exr_source,
    out: *mut *mut exr_publication,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = from_source(source, None)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_open_memory = exr_publication_open_memory;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_open_memory(
    format: exr_format,
    data: *const c_void,
    size: usize,
    out: *mut *mut exr_publication,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = give_book(
                Publication::open_memory_with_passphrase(
                    indexed_format(format, size)?,
                    bytes(data, size)?,
                    None,
                )?,
                &[],
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_open_ex = exr_publication_open_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_open_ex(
    path: *const c_char,
    passphrase: *const c_char,
    out: *mut *mut exr_publication,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = give_book(
                open_indexed_path(string(path)?, optional(passphrase)?)?,
                &[],
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_open_source_ex = exr_publication_open_source_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_open_source_ex(
    source: *const exr_source,
    passphrase: *const c_char,
    out: *mut *mut exr_publication,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = from_source(source, optional(passphrase)?)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_open_memory_ex = exr_publication_open_memory_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_open_memory_ex(
    format: exr_format,
    data: *const c_void,
    size: usize,
    passphrase: *const c_char,
    out: *mut *mut exr_publication,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            *p = give_book(
                Publication::open_memory_with_passphrase(
                    indexed_format(format, size)?,
                    bytes(data, size)?,
                    optional(passphrase)?,
                )?,
                &[],
            );
            Ok(())
        })
    }
}

fn invalid_position() -> exr_text_position {
    exr_text_position {
        part: usize::MAX,
        offset: usize::MAX,
    }
}

fn invalid_range() -> exr_text_range {
    exr_text_range {
        start: invalid_position(),
        end: invalid_position(),
    }
}

fn text_range_in(r: exr_text_range) -> TextRange {
    TextRange {
        start: TextPosition {
            part: r.start.part,
            offset: r.start.offset,
        },
        end: TextPosition {
            part: r.end.part,
            offset: r.end.offset,
        },
    }
}

fn text_range_out(r: TextRange) -> exr_text_range {
    exr_text_range {
        start: exr_text_position {
            part: r.start.part,
            offset: r.start.offset,
        },
        end: exr_text_position {
            part: r.end.part,
            offset: r.end.offset,
        },
    }
}

fn index_stats_out(s: IndexStats) -> exr_index_stats {
    exr_index_stats {
        text_bytes: s.text_bytes,
        memory_bytes: s.memory_bytes,
        peak_memory_bytes: s.peak_memory_bytes,
        disk_bytes: s.disk_bytes,
        indexed_parts: s.indexed_parts,
        total_parts: s.total_parts,
        complete: s.complete.into(),
    }
}

fn content_endpoint_view(a: &mut Arena, ep: &ContentEndpoint) -> exr_content_endpoint {
    exr_content_endpoint {
        part_id: a.string(&ep.part_id),
        part_path: a.string(&ep.part_path),
        text_revision: ep.text_revision,
        text_size: ep.text_size,
        selector: anchor_view(a, &ep.selector),
    }
}

fn content_anchor_view(anchor: &ContentAnchor) -> exr_content_anchor {
    let mut a = Arena::default();
    let out = exr_content_anchor {
        start: content_endpoint_view(&mut a, &anchor.start),
        end: content_endpoint_view(&mut a, &anchor.end),
    };
    a.publish(out.start.part_id);
    out
}

unsafe fn content_endpoint_in(ep: &exr_content_endpoint) -> Result<ContentEndpoint> {
    // SAFETY: host supplies live NUL-terminated strings or NULL for absent fields.
    unsafe {
        Ok(ContentEndpoint {
            part_id: optional(ep.part_id)?.unwrap_or_default().to_owned(),
            part_path: optional(ep.part_path)?.unwrap_or_default().to_owned(),
            text_revision: ep.text_revision,
            text_size: ep.text_size,
            selector: anchor_input(&ep.selector)?,
        })
    }
}

unsafe fn content_anchor_in(anchor: *const exr_content_anchor) -> Result<ContentAnchor> {
    // SAFETY: host supplies live content anchor for the synchronous call.
    unsafe {
        let v = input(anchor)?;
        Ok(ContentAnchor {
            start: content_endpoint_in(&v.start)?,
            end: content_endpoint_in(&v.end)?,
        })
    }
}

const _: crate::contracts::exr_publication_search = exr_publication_search;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_search(
    publication: *mut exr_publication,
    from: exr_text_position,
    needle: *const c_char,
    flags: c_uint,
    control: *const exr_control,
    result: *mut exr_search_result,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(result)?;
            *o = exr_search_result {
                found: 0,
                part: usize::MAX,
                offset: usize::MAX,
                length: 0,
            };
            let b = borrow_book(publication)?;
            let query = string(needle)?;
            if let Some(hit) = controlled(control, |c| {
                b.book.search_from(from.part, from.offset, query, flags, c)
            })? {
                *o = exr_search_result {
                    found: 1,
                    part: hit.part,
                    offset: hit.offset,
                    length: hit.length,
                };
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_search_all = exr_publication_search_all;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_search_all(
    publication: *mut exr_publication,
    needle: *const c_char,
    flags: c_uint,
    callback: exr_search_fn,
    context: *mut c_void,
    control: *const exr_control,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(count, 0);
            let b = borrow_book(publication)?;
            let query = string(needle)?;
            let total = controlled(control, |c| {
                b.book.search_all_visit(query, flags, c, |hit| {
                    if let Some(cb) = callback {
                        let r = exr_search_result {
                            found: 1,
                            part: hit.part,
                            offset: hit.offset,
                            length: hit.length,
                        };
                        Ok(cb(context, &r) != 0)
                    } else {
                        Ok(true)
                    }
                })
            })?;
            set(count, total);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_index_build = exr_publication_index_build;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_index_build(
    publication: *mut exr_publication,
    memory_limit: usize,
    max_parts: usize,
    control: *const exr_control,
    stats: *mut exr_index_stats,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(stats, exr_index_stats::default());
            let b = borrow_book(publication)?;
            let res = with_control(control, |c| b.book.index_build(memory_limit, max_parts, c));
            set(stats, index_stats_out(b.book.index_info()));
            res.map(|_| ())
        })
    }
}

const _: crate::contracts::exr_publication_index_search = exr_publication_index_search;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_index_search(
    publication: *mut exr_publication,
    needle: *const c_char,
    flags: c_uint,
    cursor: *mut exr_index_cursor,
    max_results: usize,
    callback: exr_search_fn,
    context: *mut c_void,
    control: *const exr_control,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(count, 0);
            if cursor.is_null() || !cursor.is_aligned() {
                return Err(Error::argument("Missing index cursor"));
            }
            let b = borrow_book(publication)?;
            let query = string(needle)?;
            let initial = *cursor;
            let mut cur = IndexCursor {
                next: TextPosition {
                    part: initial.next.part,
                    offset: initial.next.offset,
                },
                done: initial.done != 0,
            };
            let total = with_control(control, |c| {
                b.book
                    .index_search_sdk(query, flags, &mut cur, max_results, c, |hit| {
                        if let Some(cb) = callback {
                            let r = exr_search_result {
                                found: 1,
                                part: hit.part,
                                offset: hit.offset,
                                length: hit.length,
                            };
                            Ok(cb(context, &r) != 0)
                        } else {
                            Ok(true)
                        }
                    })
            })?;
            *cursor = exr_index_cursor {
                next: exr_text_position {
                    part: cur.next.part,
                    offset: cur.next.offset,
                },
                done: cur.done.into(),
            };
            set(count, total);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_index_info = exr_publication_index_info;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_index_info(
    publication: *mut exr_publication,
    stats: *mut exr_index_stats,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(stats)?;
            *o = index_stats_out(borrow_book(publication)?.book.index_info());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_index_save = exr_publication_index_save;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_index_save(
    publication: *mut exr_publication,
    path: *const c_char,
    revision: *const c_char,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let b = borrow_book(publication)?;
            let p = string(path)?;
            let rev = string(revision)?;
            controlled(control, |c| b.book.index_save(p, rev, c))
        })
    }
}

const _: crate::contracts::exr_publication_index_load = exr_publication_index_load;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_index_load(
    publication: *mut exr_publication,
    path: *const c_char,
    revision: *const c_char,
    memory_limit: usize,
    control: *const exr_control,
    stats: *mut exr_index_stats,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(stats, exr_index_stats::default());
            let b = borrow_book(publication)?;
            let p = string(path)?;
            let rev = string(revision)?;
            let loaded = controlled(control, |c| b.book.index_load(p, rev, memory_limit, c))?;
            set(stats, index_stats_out(loaded));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_anchor_from_range = exr_anchor_from_range;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_anchor_from_range(
    publication: *mut exr_publication,
    range: *const exr_text_range,
    control: *const exr_control,
    out: *mut exr_content_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            let r = text_range_in(*input(range)?);
            let b = borrow_book(publication)?;
            let anchor = controlled(control, |c| b.book.anchor_from_range(r, c))?;
            *o = content_anchor_view(&anchor);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_range_from_anchor = exr_range_from_anchor;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_range_from_anchor(
    publication: *mut exr_publication,
    anchor: *const exr_content_anchor,
    control: *const exr_control,
    out: *mut exr_text_range_match,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            *o = exr_text_range_match {
                state: EXR_ANCHOR_MISSING,
                range: invalid_range(),
            };
            let a = content_anchor_in(anchor)?;
            let b = borrow_book(publication)?;
            let m = controlled(control, |c| b.book.range_from_anchor(&a, c))?;
            *o = exr_text_range_match {
                state: m.state as exr_anchor_state,
                range: m.range.map_or_else(invalid_range, text_range_out),
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_content_anchor_free = exr_content_anchor_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_content_anchor_free(anchor: *mut exr_content_anchor) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            if !anchor.is_null() && anchor.is_aligned() {
                release((*anchor).start.part_id);
                set(anchor, exr_content_anchor::default());
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_range_to_cfi = exr_range_to_cfi;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_range_to_cfi(
    publication: *mut exr_publication,
    range: *const exr_text_range,
    control: *const exr_control,
    out: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            let r = text_range_in(*input(range)?);
            let b = borrow_book(publication)?;
            let cfi = controlled(control, |c| b.book.range_to_cfi(r, c))?;
            *o = owned_string(&cfi);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_range_from_cfi = exr_range_from_cfi;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_range_from_cfi(
    publication: *mut exr_publication,
    cfi: *const c_char,
    control: *const exr_control,
    out: *mut exr_text_range,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            *o = invalid_range();
            let b = borrow_book(publication)?;
            let s = string(cfi)?;
            let r = controlled(control, |c| b.book.range_from_cfi(s, c))?;
            *o = text_range_out(r);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_anchor_to_cfi = exr_anchor_to_cfi;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_anchor_to_cfi(
    publication: *mut exr_publication,
    anchor: *const exr_content_anchor,
    control: *const exr_control,
    out: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            let a = content_anchor_in(anchor)?;
            let b = borrow_book(publication)?;
            let cfi = controlled(control, |c| b.book.anchor_to_cfi(&a, c))?;
            *o = owned_string(&cfi);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_anchor_from_cfi = exr_anchor_from_cfi;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_anchor_from_cfi(
    publication: *mut exr_publication,
    cfi: *const c_char,
    control: *const exr_control,
    out: *mut exr_content_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            let b = borrow_book(publication)?;
            let s = string(cfi)?;
            let anchor = controlled(control, |c| b.book.anchor_from_cfi(s, c))?;
            *o = content_anchor_view(&anchor);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_range_expand = exr_range_expand;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_range_expand(
    publication: *mut exr_publication,
    range: *const exr_text_range,
    unit: exr_range_unit,
    control: *const exr_control,
    out: *mut exr_text_range,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: range and out may alias; read range before initializing out.
    unsafe {
        status(error, || {
            let r = text_range_in(*input(range)?);
            let o = output(out)?;
            *o = invalid_range();
            let u = match unit {
                EXR_RANGE_CHAR => RangeUnit::Char,
                EXR_RANGE_WORD => RangeUnit::Word,
                EXR_RANGE_SENTENCE => RangeUnit::Sentence,
                EXR_RANGE_PARAGRAPH => RangeUnit::Paragraph,
                _ => return Err(Error::argument("Invalid range unit")),
            };
            let b = borrow_book(publication)?;
            let expanded = controlled(control, |c| b.book.range_expand_cross(r, u, c))?;
            *o = text_range_out(expanded);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_cfi_create = exr_publication_cfi_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_cfi_create(
    publication: *mut exr_publication,
    part: usize,
    document: *const exr_document,
    point: *const exr_cfi_point,
    control: *const exr_control,
    cfi: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(cfi)?;
            let b = borrow_book(publication)?;
            let doc = get(document)?;
            if doc.source_pub != Some((b.id, part)) {
                return Err(Error::argument(
                    "Document snapshot does not belong to this publication part",
                ));
            }
            let pt = point_input(input(point)?)?;
            let text = controlled(control, |c| b.book.cfi_create(part, &doc.doc, pt, 0, c))?;
            *o = owned_string(&text);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_cfi_create_quoted = exr_publication_cfi_create_quoted;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_cfi_create_quoted(
    publication: *mut exr_publication,
    part: usize,
    document: *const exr_document,
    point: *const exr_cfi_point,
    context_scalars: usize,
    control: *const exr_control,
    cfi: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(cfi)?;
            if context_scalars == 0 || context_scalars > 32 {
                return Err(Error::argument("Quoted CFI requires 1..32 context scalars"));
            }
            let b = borrow_book(publication)?;
            let doc = get(document)?;
            if doc.source_pub != Some((b.id, part)) {
                return Err(Error::argument(
                    "Document snapshot does not belong to this publication part",
                ));
            }
            let pt = point_input(input(point)?)?;
            let text = controlled(control, |c| {
                b.book.cfi_create(part, &doc.doc, pt, context_scalars, c)
            })?;
            *o = owned_string(&text);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_publication_cfi_resolve = exr_publication_cfi_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_cfi_resolve(
    publication: *mut exr_publication,
    cfi: *const c_char,
    control: *const exr_control,
    part: *mut usize,
    document: *mut *mut exr_document,
    point: *mut exr_cfi_point,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p_out = output(part)?;
            let d_out = output(document)?;
            let pt_out = point_output(point)?;
            *p_out = usize::MAX;
            let b = borrow_book(publication)?;
            let s = string(cfi)?;
            let (idx, doc, pt) = controlled(control, |c| b.book.cfi_resolve(s, c))?;
            *p_out = idx;
            *d_out = give_pub_part(doc, b.id, idx);
            *pt_out = point_view(pt);
            Ok(())
        })
    }
}
const _: crate::contracts::exr_document_ssml = exr_document_ssml;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_ssml(
    publication: *mut exr_publication,
    from_position: exr_ssml_position,
    max_chars: usize,
    out: *mut exr_ssml_chunk,
    flags: c_uint,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let f = from_position;
            let chunk = controlled(control, |c| {
                exreader_reflow::ssml::document_ssml(
                    &borrow_book(publication)?.book,
                    exreader_reflow::ssml::SsmlPosition {
                        part: f.part,
                        offset: f.offset,
                        node: f.node,
                    },
                    max_chars,
                    flags,
                    c,
                )
            })?;
            let mut a = Arena::default();
            let text = a.string(&chunk.ssml);
            let lines = chunk
                .sentences
                .iter()
                .map(|s| exr_ssml_sentence {
                    range: exr_text_range {
                        start: exr_text_position {
                            part: s.part,
                            offset: s.start_offset,
                        },
                        end: exr_text_position {
                            part: s.part,
                            offset: s.end_offset,
                        },
                    },
                    ssml_start: s.ssml_start,
                    ssml_end: s.ssml_end,
                })
                .collect();
            *p = exr_ssml_chunk {
                ssml: text,
                size: chunk.ssml.len(),
                characters: chunk.characters,
                sentences: a.slice(lines),
                sentence_count: chunk.sentences.len(),
                next: exr_ssml_position {
                    part: chunk.next.part,
                    offset: chunk.next.offset,
                    node: chunk.next.node,
                },
                end: chunk.end.into(),
            };
            a.publish(text);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_ssml_chunk_free = exr_ssml_chunk_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_ssml_chunk_free(chunk: *mut exr_ssml_chunk) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            if !chunk.is_null() {
                release((*chunk).ssml);
                set(chunk, Default::default())
            }
            Ok(())
        })
    }
}
