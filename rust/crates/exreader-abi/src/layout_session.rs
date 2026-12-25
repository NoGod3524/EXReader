// SPDX-License-Identifier: MIT
//! Session view ownership and generated table-of-contents layouts.
use crate::{
    document::give_shared,
    layout::{LayoutHandle, configuration, font_arc, give_layout},
    layout_book::borrow_book,
    raw::*,
    support::*,
};
use exreader_core::error::{Error, Result};
use exreader_reflow::pager::{
    Session, TocPageOptions, toc_pages_create, toc_pages_entries, toc_pages_entry_at,
    toc_pages_entry_for_offset, toc_pages_label,
};
use std::{
    cell::{Ref, RefCell, RefMut},
    ffi::{CString, c_char},
    ptr::{null, null_mut},
};
struct PartView {
    part: usize,
    doc: *mut exr_document,
    layout: *mut exr_layout,
}
impl Drop for PartView {
    fn drop(&mut self) {
        // SAFETY: these borrowed handles belong to the active session cache entry.
        unsafe {
            drop(take(self.doc));
            drop(take(self.layout));
        }
    }
}
pub(crate) struct Parts {
    engine: Session,
    views: Vec<PartView>,
    font: *mut exr_font,
    control: exr_control,
}
impl Handle for exr_session {
    type Data = RefCell<Parts>;
}
unsafe fn borrow_session<'a>(p: *const exr_session) -> Result<Ref<'a, Parts>> {
    // SAFETY: the checked handle stays live throughout this serialized request.
    unsafe { get(p)? }
        .try_borrow()
        .map_err(|_| Error::argument("Reentrant session request"))
}
unsafe fn borrow_session_mut<'a>(p: *mut exr_session) -> Result<RefMut<'a, Parts>> {
    // SAFETY: the checked handle stays live throughout this serialized request.
    unsafe { get(p)? }
        .try_borrow_mut()
        .map_err(|_| Error::argument("Reentrant session request"))
}
impl Parts {
    fn invalidate(&mut self) {
        self.views.clear();
    }
    fn sync(&mut self) {
        let resident = self.engine.resident_parts();
        self.views
            .retain(|v| resident.iter().any(|(part, _, _)| *part == v.part));
        for (part, doc, layout) in resident {
            if let Some(v) = self.views.iter().find(|v| v.part == part) {
                // SAFETY: the host cannot reenter the active session, and this
                // entry owns its registered document handle until eviction.
                let same_doc =
                    unsafe { get(v.doc) }.is_ok_and(|h| std::sync::Arc::ptr_eq(&h.doc, &doc));
                // SAFETY: the host cannot reenter the active session, and this
                // entry owns its registered layout handle until eviction.
                let same_layout = unsafe { get(v.layout) }
                    .is_ok_and(|h| std::sync::Arc::ptr_eq(&h.layout, &layout));
                if same_doc && same_layout {
                    continue;
                }
            }
            self.views.retain(|v| v.part != part);
            self.views.push(PartView {
                part,
                doc: give_shared(doc),
                layout: give(LayoutHandle::new(layout, self.font)),
            });
        }
    }
}
impl Drop for Parts {
    fn drop(&mut self) {
        self.invalidate()
    }
}
unsafe fn toc_options(p: *const exr_toc_page_options) -> Result<Option<TocPageOptions>> {
    if p.is_null() {
        return Ok(None);
    }
    // SAFETY: all options are copied before the synchronous call returns.
    unsafe {
        let o = versioned(p, &[size_of::<exr_toc_page_options>()])?;
        let labels = if o.labels.is_null() && o.label_count == 0 {
            None
        } else {
            Some(
                slice(o.labels, o.label_count, 10_000)?
                    .iter()
                    .map(|&p| Ok(optional(p)?.unwrap_or_default().to_owned()))
                    .collect::<Result<_>>()?,
            )
        };
        Ok(Some(TocPageOptions {
            labels,
            title: optional(o.title)?.map(str::to_owned),
            continued_title: optional(o.continued_title)?.map(str::to_owned),
        }))
    }
}

const _: crate::contracts::exr_session_create = exr_session_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_session_create(
    publication: *mut exr_publication,
    font: *mut exr_font,
    config: *const exr_layout_config,
    capacity: usize,
    out: *mut *mut exr_session,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            if font.is_null() {
                return Err(Error::argument("Missing font"));
            }
            let (cfg, ctl) = configuration(config)?;
            let engine = Session::create_with_document_size(
                borrow_book(publication)?.book.clone(),
                font_arc(font)?,
                &cfg,
                capacity,
                crate::document::document_payload,
            )?;
            *p = give(RefCell::new(Parts {
                engine,
                font,
                views: Vec::new(),
                control: ctl,
            }));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_session_get = exr_session_get;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_session_get(
    session: *mut exr_session,
    part: usize,
    document: *mut *const exr_document,
    layout: *mut *const exr_layout,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(document, null());
            set(layout, null());
            let (d, l) = (output(document)?, output(layout)?);
            let mut h = borrow_session_mut(session)?;
            let ctl = h.control;
            with_control(&ctl, |c| h.engine.get(part, c).map(|_| ()))?;
            h.sync();
            let view = h
                .views
                .iter()
                .find(|v| v.part == part)
                .ok_or_else(|| Error::format("Missing session layout"))?;
            *d = view.doc;
            *l = view.layout;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_session_set_budget = exr_session_set_budget;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_session_set_budget(
    session: *mut exr_session,
    bytes: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let mut h = borrow_session_mut(session)?;
            h.engine.set_budget(bytes);
            h.sync();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_session_set_hyphenator = exr_session_set_hyphenator;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_session_set_hyphenator(
    session: *mut exr_session,
    hyphenator: *mut exr_hyphenator,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let mut h = borrow_session_mut(session)?;
            let hy = if hyphenator.is_null() {
                None
            } else {
                Some(get(hyphenator)?.dictionary.clone())
            };
            h.engine.set_hyphenator(hy);
            h.invalidate();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_session_clear = exr_session_clear;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_session_clear(session: *mut exr_session) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            let mut h = borrow_session_mut(session)?;
            h.engine.clear();
            h.invalidate();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_session_free = exr_session_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_session_free(session: *mut exr_session) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            // A callback of an active request must not free its own session.
            drop(borrow_session_mut(session)?);
            drop(take(session));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_session_cached = exr_session_cached;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_session_cached(session: *const exr_session) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(borrow_session(session)?.engine.cached())) }
}

const _: crate::contracts::exr_session_cached_bytes = exr_session_cached_bytes;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_session_cached_bytes(session: *const exr_session) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(borrow_session(session)?.engine.cached_bytes())) }
}

const _: crate::contracts::exr_toc_pages_create = exr_toc_pages_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_toc_pages_create(
    publication: *mut exr_publication,
    font: *mut exr_font,
    config: *const exr_layout_config,
    options: *const exr_toc_page_options,
    out: *mut *mut exr_layout,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            if font.is_null() {
                return Err(Error::argument("Missing font"));
            }
            let (cfg, ctl) = configuration(config)?;
            let mut b = borrow_book(publication)?;
            let opts = toc_options(options)?;
            if let Some(labels) = opts.as_ref().and_then(|o| o.labels.as_ref())
                && labels.len() != b.book.try_toc(None)?.len()
            {
                return Err(Error::argument("Invalid TOC label count"));
            }
            if let Some(l) = controlled(&ctl, |_| {
                toc_pages_create(&mut b.book, font_arc(font)?, &cfg, opts.as_ref())
            })? {
                *p = give_layout(l, font)
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_toc_pages_entries = exr_toc_pages_entries;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_toc_pages_entries(
    layout: *const exr_layout,
    page: usize,
    first: *mut usize,
    count: *mut usize,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(null_mut(), || {
            set(first, 0);
            set(count, 0);
            let (i, n) = toc_pages_entries(&get(layout)?.layout, page)
                .ok_or_else(|| Error::argument("Expected a contents page"))?;
            *output(first)? = i;
            *output(count)? = n;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_toc_pages_entry_at = exr_toc_pages_entry_at;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_toc_pages_entry_at(
    layout: *const exr_layout,
    page: usize,
    x: f32,
    y: f32,
    entry: *mut usize,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(null_mut(), || {
            let o = output(entry)?;
            *o = usize::MAX;
            let l = &get(layout)?.layout;
            if toc_pages_entries(l, page).is_none() || !x.is_finite() || !y.is_finite() {
                return Err(Error::argument("Invalid contents hit"));
            }
            *o = toc_pages_entry_at(l, page, x, y).unwrap_or(usize::MAX);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_toc_pages_label = exr_toc_pages_label;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_toc_pages_label(
    layout: *const exr_layout,
    page: usize,
) -> *const c_char {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            let h = get(layout)?;
            toc_pages_label(&h.layout, page)
                .ok_or_else(|| Error::argument("Expected a contents page"))?;
            let labels = h.labels.get_or_init(|| {
                (0..h.layout.pages().len())
                    .map(|i| {
                        CString::new(toc_pages_label(&h.layout, i).unwrap_or_default())
                            .unwrap_or_default()
                    })
                    .collect()
            });
            Ok(labels[page].as_ptr())
        })
    }
}

const _: crate::contracts::exr_toc_pages_entry_for_offset = exr_toc_pages_entry_for_offset;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_toc_pages_entry_for_offset(
    layout: *const exr_layout,
    offset: usize,
) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(usize::MAX, || {
            Ok(toc_pages_entry_for_offset(&get(layout)?.layout, offset).unwrap_or(usize::MAX))
        })
    }
}
